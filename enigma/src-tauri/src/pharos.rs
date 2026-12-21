//! Friends: Pharos 1:1 messaging (Stage 4), on top of `pharos-node`.
//!
//! The engine's state lives sealed in the vault (`pharos/state`) and is saved
//! on every change. It starts after unlock (`pharos_start`, called by the
//! window) and stops on lock. Its own arti instance keeps its keys under the
//! profile's `pharos-tor/` folder; the rendezvous keys are derived, so that
//! folder holds no secret that is not also in the vault.

use pharos_node::net::TorNet;
use pharos_node::{parse_fp, Event, FriendView, Message, Node, State, Status};
use serde::Serialize;
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::Mutex;

const NS: &str = "pharos";
const KEY: &str = "state";
/// The owner's key to our Relay's status (`pharos_node::OwnerKey`), when the
/// Relay was given by its owner's code.
const OWNER: &str = "relay-owner";
/// Background round: listeners, pairings, mailbox, outbox.
const TICK: Duration = Duration::from_secs(60);

#[derive(Default)]
pub struct PharosState(pub Mutex<Option<Running>>);

pub struct Running {
    node: Node<TorNet>,
    tasks: Vec<tauri::async_runtime::JoinHandle<()>>,
}

fn base(app: &AppHandle) -> std::path::PathBuf {
    let profile = app
        .try_state::<crate::AppConfigState>()
        .and_then(|s| s.lock().ok().map(|c| c.profile.clone()))
        .unwrap_or_else(|| "default".into());
    app.path()
        .app_data_dir()
        .unwrap_or_else(|_| ".".into())
        .join("profiles")
        .join(crate::safe_filename_component(&profile))
        .join("pharos-tor")
}

async fn node(app: &AppHandle) -> Result<Node<TorNet>, String> {
    let st = app.state::<PharosState>();
    let g = st.0.lock().await;
    g.as_ref().map(|r| r.node.clone()).ok_or_else(|| "Friends has not started (unlock first)".into())
}

#[derive(Serialize, Clone)]
pub struct Me {
    name: String,
    fingerprint: String,
    id: String,
    relay: Option<String>,
    /// We hold the owner's code of this Relay: its status can be shown.
    relay_owner: bool,
}

#[derive(Serialize, Clone)]
pub struct MessageView {
    id: String,
    friend: String,
    text: String,
    sent_ms: u64,
    status: Status,
    /// An image's type and size; the window asks for its bytes with `pharos_image`.
    image: Option<pharos_node::ImageMeta>,
}

impl From<Message> for MessageView {
    fn from(m: Message) -> Self {
        MessageView {
            id: pharos_node::hex(&m.id),
            friend: pharos_node::hex(&m.friend),
            text: m.text,
            sent_ms: m.sent_ms,
            status: m.status,
            image: m.image,
        }
    }
}

/// Image bytes in the vault (`pharos-img/<message id>`), sealed like everything
/// else, apart from the state so saving the state stays cheap.
struct VaultBlobs(AppHandle);

const IMG_NS: &str = "pharos-img";

impl pharos_node::Blobs for VaultBlobs {
    fn put(&self, id: &[u8; 16], data: &[u8]) {
        let _ = crate::vault::put(&self.0, IMG_NS, &pharos_node::hex(id), data);
    }
    fn get(&self, id: &[u8; 16]) -> Option<Vec<u8>> {
        crate::vault::get(&self.0, IMG_NS, &pharos_node::hex(id)).ok().flatten()
    }
    fn remove(&self, id: &[u8; 16]) {
        let _ = crate::vault::delete(&self.0, IMG_NS, &pharos_node::hex(id));
    }
}

/// The stored owner's key, if it is for the Relay in use.
fn owner_key(app: &AppHandle, n: &Node<TorNet>) -> Option<pharos_node::OwnerKey> {
    let key = pharos_node::OwnerKey::from_bytes(&crate::vault::get(app, NS, OWNER).ok()??)?;
    (Some(&key.onion) == n.relay().as_ref()).then_some(key)
}

fn me_of(app: &AppHandle, n: &Node<TorNet>) -> Me {
    Me {
        relay_owner: owner_key(app, n).is_some(),
        name: n.name(),
        fingerprint: n.fingerprint_words(),
        id: pharos_node::hex(&n.fingerprint()),
        relay: n.relay(),
    }
}

/// Start (idempotent): load or create the state, bootstrap Tor, run the rounds.
#[tauri::command]
pub async fn pharos_start(app: AppHandle, name: Option<String>) -> Result<Me, String> {
    let st = app.state::<PharosState>();
    let mut g = st.0.lock().await;
    if let Some(r) = g.as_ref() {
        return Ok(me_of(&app, &r.node));
    }
    let state = match crate::vault::get(&app, NS, KEY)? {
        Some(b) => State::from_bytes(&b).map_err(|e| e.to_string())?,
        None => State::new(name.as_deref().map(str::trim).filter(|n| !n.is_empty()).unwrap_or("Enigma")),
    };
    crate::vault::put(&app, NS, KEY, &state.to_bytes())?;
    let dir = base(&app);
    let tor = pharos_tor::Tor::start(dir.join("state"), dir.join("cache"), false).await.map_err(|e| e.to_string())?;
    let blobs = std::sync::Arc::new(VaultBlobs(app.clone()));
    let (node, mut events) = Node::with_blobs(state, TorNet(tor), pharos_node::system_clock(), blobs);

    let (a, n) = (app.clone(), node.clone());
    let forward = tauri::async_runtime::spawn(async move {
        while let Some(e) = events.recv().await {
            match e {
                Event::Changed => {
                    let _ = crate::vault::put(&a, NS, KEY, &n.snapshot());
                }
                Event::Message(m) => {
                    let incoming = m.status == Status::Received;
                    let v = MessageView::from(m);
                    let _ = a.emit("pharos://message", v.clone());
                    if incoming {
                        notify(&a, &n, &v);
                    }
                }
                Event::Status { id, status } => {
                    let _ = a.emit("pharos://status", serde_json::json!({ "id": pharos_node::hex(&id), "status": status }));
                }
                Event::FriendAdded { .. } | Event::FriendMoved { .. } => {
                    let _ = a.emit("pharos://friends", ());
                }
            }
        }
    });
    let n = node.clone();
    let rounds = tauri::async_runtime::spawn(async move {
        loop {
            n.tick().await;
            tokio::time::sleep(TICK).await;
        }
    });
    let me = me_of(&app, &node);
    *g = Some(Running { node, tasks: vec![forward, rounds] });
    Ok(me)
}

fn notify(app: &AppHandle, n: &Node<TorNet>, m: &MessageView) {
    use tauri_plugin_notification::NotificationExt;
    let from = n.friends().into_iter().find(|f| f.id == m.friend).map(|f| f.name).unwrap_or_default();
    // The text stays in the app: a notification can be read on a locked screen.
    let what = if m.image.is_some() { "new image" } else { "new message" };
    let _ = app.notification().builder().title("Enigma").body(format!("{from}: {what}")).show();
}

/// Stop on lock: hosting ends, the state is already saved.
pub async fn stop(app: &AppHandle) {
    if let Some(st) = app.try_state::<PharosState>() {
        if let Some(r) = st.0.lock().await.take() {
            r.node.stop_listeners();
            let _ = crate::vault::put(app, NS, KEY, &r.node.snapshot());
            for t in r.tasks {
                t.abort();
            }
        }
    }
}

#[tauri::command]
pub async fn pharos_me(app: AppHandle) -> Result<Me, String> {
    Ok(me_of(&app, &node(&app).await?))
}

#[tauri::command]
pub async fn pharos_set_name(app: AppHandle, name: String) -> Result<Me, String> {
    let n = node(&app).await?;
    n.set_name(&name).map_err(|e| e.to_string())?;
    Ok(me_of(&app, &n))
}

#[tauri::command]
/// Use a Relay: `text` is its code (`pharos-relay:…`, from its page in Tor
/// Browser or `relay code`, scanned or pasted), its owner's code
/// (`pharos-owner:…`, from `relay owner`) or its bare .onion address; empty
/// means none. Enigma connects to it before saving.
pub async fn pharos_set_relay(app: AppHandle, text: Option<String>) -> Result<Me, String> {
    let n = node(&app).await?;
    let target = pharos_node::parse_relay(text.as_deref().unwrap_or("")).map_err(|e| e.to_string())?;
    let owner = target.as_ref().and_then(|t| t.owner.clone());
    n.set_relay(target.map(|t| t.onion)).await.map_err(|e| e.to_string())?;
    match owner {
        Some(key) => crate::vault::put(&app, NS, OWNER, &key.to_bytes())?,
        // Another Relay, or none: the old one's key is of no use and is not kept.
        None if owner_key(&app, &n).is_none() => crate::vault::delete(&app, NS, OWNER)?,
        None => {}
    }
    Ok(me_of(&app, &n))
}

/// How full our own Relay is (needs its owner's code). Asked over Tor: it
/// can take a while.
#[tauri::command]
pub async fn pharos_relay_status(app: AppHandle) -> Result<pharos_node::relay::Status, String> {
    let n = node(&app).await?;
    let key = owner_key(&app, &n).ok_or("this Enigma does not hold the owner's code of its Relay")?;
    n.relay_status(&key).await.map_err(|e| e.to_string())
}

/// What to show a friend: `code` as the QR (short; it works while this Enigma
/// runs, until someone pairs with it or a day passes), `text` as the whole
/// card to send (too long for a QR since the post-quantum key package).
#[derive(Serialize)]
pub struct CardView {
    code: String,
    text: String,
}

#[tauri::command]
pub async fn pharos_card(app: AppHandle) -> Result<CardView, String> {
    let n = node(&app).await?;
    Ok(CardView { code: n.my_pair_code().await.map_err(|e| e.to_string())?, text: n.my_card().map_err(|e| e.to_string())? })
}

#[derive(Serialize)]
pub struct ScanView {
    friend: String,
    name: String,
    reply: Option<String>,
}

#[tauri::command]
pub async fn pharos_scan(app: AppHandle, text: String) -> Result<ScanView, String> {
    let s = node(&app).await?.scan(&text).await.map_err(|e| e.to_string())?;
    Ok(ScanView { friend: pharos_node::hex(&s.friend), name: s.name, reply: s.reply })
}

#[tauri::command]
pub async fn pharos_accept(app: AppHandle, text: String) -> Result<String, String> {
    let fp = node(&app).await?.accept_reply(&text).map_err(|e| e.to_string())?;
    Ok(pharos_node::hex(&fp))
}

#[tauri::command]
pub async fn pharos_friends(app: AppHandle) -> Result<Vec<FriendView>, String> {
    Ok(node(&app).await?.friends())
}

#[tauri::command]
pub async fn pharos_messages(app: AppHandle, friend: String) -> Result<Vec<MessageView>, String> {
    let fp = parse_fp(&friend).map_err(|e| e.to_string())?;
    Ok(node(&app).await?.messages(&fp).into_iter().map(Into::into).collect())
}

/// Queue and return at once; delivery runs in the background (it can take a
/// minute over Tor) and reports through `pharos://status`.
#[tauri::command]
pub async fn pharos_send(app: AppHandle, friend: String, text: String) -> Result<String, String> {
    let fp = parse_fp(&friend).map_err(|e| e.to_string())?;
    let n = node(&app).await?;
    let id = n.queue(&fp, &text).map_err(|e| e.to_string())?;
    tauri::async_runtime::spawn(async move {
        let _ = n.deliver(&fp).await;
    });
    Ok(pharos_node::hex(&id))
}

/// Queue a small image (WebP, JPEG or PNG, at most 192 KiB; the window shrinks
/// a picture first), base64. Sent whole, in the background, like a text.
#[tauri::command]
pub async fn pharos_send_image(app: AppHandle, friend: String, mime: String, data: String) -> Result<String, String> {
    let fp = parse_fp(&friend).map_err(|e| e.to_string())?;
    let bytes = data_encoding::BASE64.decode(data.as_bytes()).map_err(|_| "the image did not arrive whole".to_string())?;
    let n = node(&app).await?;
    let id = n.queue_image(&fp, &mime, bytes).map_err(|e| e.to_string())?;
    tauri::async_runtime::spawn(async move {
        let _ = n.deliver(&fp).await;
    });
    Ok(pharos_node::hex(&id))
}

#[derive(Serialize)]
pub struct ImageView {
    mime: String,
    /// base64
    data: String,
}

/// An image message's bytes, for the window to show.
#[tauri::command]
pub async fn pharos_image(app: AppHandle, id: String) -> Result<ImageView, String> {
    let id = parse_fp(&id).map_err(|e| e.to_string())?;
    let (mime, data) = node(&app).await?.image(&id).ok_or("that image is no longer kept")?;
    Ok(ImageView { mime, data: data_encoding::BASE64.encode(&data) })
}

#[tauri::command]
pub async fn pharos_remove(app: AppHandle, friend: String) -> Result<(), String> {
    let fp = parse_fp(&friend).map_err(|e| e.to_string())?;
    node(&app).await?.remove_friend(&fp);
    Ok(())
}

/// "Check now": one background round, on demand.
#[tauri::command]
pub async fn pharos_sync(app: AppHandle) -> Result<(), String> {
    let n = node(&app).await?;
    n.tick().await;
    for f in n.friends() {
        if let Ok(fp) = parse_fp(&f.id) {
            let _ = n.lookup(&fp).await;
        }
    }
    Ok(())
}
