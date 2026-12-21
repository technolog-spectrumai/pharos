//! A demo bridge: the real Pharos engine behind Enigma' window in a plain
//! browser, for screenshots and UI work without Tauri or Tor.
//!
//!   cargo run -p pharos-node --example demo_bridge      # http://127.0.0.1:8977
//!
//! Three nodes (alice, bob, carol) and a real Relay run on the in-process
//! network. `POST /call/{profile}/{command}` with the command's JSON arguments
//! answers as `src-tauri/src/pharos.rs` would; `GET /events/{profile}?since=n`
//! returns the events since `n`. A browser shim (enigma/tests/e2e/bridge.ts)
//! routes the window's `pharos_*` invokes here.

use axum::extract::{Path, Query, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use pharos_node::net::MemNet;
use pharos_node::{hex, parse_fp, Event, Message, Node, State as NodeState, Status};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// The demo Relay' page (with its code for Enigma) is also on plain loopback
/// HTTP here, for a browser to open as Tor Browser would open the onion.
const RELAY_HTTP: &str = "127.0.0.1:8978";

/// A well-formed onion address for the demo Relay (any 32 bytes make one).
fn relay_onion() -> String {
    pharos_rendezvous::onion_address(&[0x50; 32])
}

struct Peer {
    node: Node<MemNet>,
    /// Offline: no background rounds, no listeners (a closed laptop).
    offline: Arc<std::sync::atomic::AtomicBool>,
    events: Arc<Mutex<Vec<Value>>>,
    /// The owner's key to the Relay's status, as the app keeps it in its vault.
    owner: Mutex<Option<pharos_node::OwnerKey>>,
}

impl Peer {
    fn owner(&self) -> Option<pharos_node::OwnerKey> {
        self.owner.lock().unwrap().clone().filter(|k| Some(&k.onion) == self.node.relay().as_ref())
    }
}

type Peers = Arc<HashMap<String, Peer>>;

fn msg(m: &Message) -> Value {
    json!({ "id": hex(&m.id), "friend": hex(&m.friend), "text": m.text, "sent_ms": m.sent_ms, "status": m.status, "image": m.image })
}

fn me(p: &Peer) -> Value {
    let n = &p.node;
    json!({ "name": n.name(), "fingerprint": n.fingerprint_words(), "id": hex(&n.fingerprint()), "relay": n.relay(), "relay_owner": p.owner().is_some() })
}

async fn call(State(p): State<Peers>, Path((who, cmd)): Path<(String, String)>, Json(a): Json<Value>) -> Json<Value> {
    let Some(peer) = p.get(&who) else { return Json(json!({ "error": "no such profile" })) };
    let n = &peer.node;
    let s = |k: &str| a.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
    let r: anyhow::Result<Value> = async {
        Ok(match cmd.as_str() {
            "pharos_start" | "pharos_me" => me(peer),
            "pharos_set_name" => {
                n.set_name(&s("name"))?;
                me(peer)
            }
            "pharos_set_relay" => {
                let target = pharos_node::parse_relay(a.get("text").and_then(|v| v.as_str()).unwrap_or(""))?;
                let owner = target.as_ref().and_then(|t| t.owner.clone());
                n.set_relay(target.map(|t| t.onion)).await?;
                if owner.is_some() || peer.owner().is_none() {
                    *peer.owner.lock().unwrap() = owner;
                }
                me(peer)
            }
            "pharos_relay_status" => {
                let key = peer.owner().ok_or_else(|| anyhow::anyhow!("this Enigma does not hold the owner's code of its Relay"))?;
                serde_json::to_value(n.relay_status(&key).await?)?
            }
            "pharos_card" => json!({ "code": n.my_pair_code().await?, "text": n.my_card()? }),
            "pharos_scan" => {
                let r = n.scan(&s("text")).await?;
                json!({ "friend": hex(&r.friend), "name": r.name, "reply": r.reply })
            }
            "pharos_accept" => json!(hex(&n.accept_reply(&s("text"))?)),
            "pharos_friends" => serde_json::to_value(n.friends())?,
            "pharos_messages" => json!(n.messages(&parse_fp(&s("friend"))?).iter().map(msg).collect::<Vec<_>>()),
            "pharos_send" => {
                let fp = parse_fp(&s("friend"))?;
                let id = n.queue(&fp, &s("text"))?;
                let n = n.clone();
                tokio::spawn(async move {
                    // Tor takes a moment; so does the demo.
                    tokio::time::sleep(std::time::Duration::from_millis(900)).await;
                    let _ = n.deliver(&fp).await;
                });
                json!(hex(&id))
            }
            "pharos_send_image" => {
                let fp = parse_fp(&s("friend"))?;
                let data = data_encoding::BASE64.decode(s("data").as_bytes())?;
                let id = n.queue_image(&fp, &s("mime"), data)?;
                let n = n.clone();
                tokio::spawn(async move {
                    // A picture over Tor takes a few seconds.
                    tokio::time::sleep(std::time::Duration::from_millis(2500)).await;
                    let _ = n.deliver(&fp).await;
                });
                json!(hex(&id))
            }
            "pharos_image" => {
                let (mime, data) = n.image(&parse_fp(&s("id"))?).ok_or_else(|| anyhow::anyhow!("that image is no longer kept"))?;
                json!({ "mime": mime, "data": data_encoding::BASE64.encode(&data) })
            }
            "pharos_remove" => {
                n.remove_friend(&parse_fp(&s("friend"))?);
                Value::Null
            }
            "pharos_sync" => {
                n.tick().await;
                Value::Null
            }
            // Demo controls.
            "demo_offline" => {
                peer.offline.store(true, std::sync::atomic::Ordering::SeqCst);
                n.stop_listeners();
                Value::Null
            }
            "demo_online" => {
                peer.offline.store(false, std::sync::atomic::Ordering::SeqCst);
                n.refresh_listeners().await?;
                Value::Null
            }
            "demo_fetch" => json!(n.fetch_mailboxes().await?),
            other => anyhow::bail!("unknown command {other}"),
        })
    }
    .await;
    Json(match r {
        Ok(v) => json!({ "ok": v }),
        Err(e) => json!({ "error": e.to_string() }),
    })
}

#[derive(serde::Deserialize)]
struct Since {
    since: usize,
}

async fn events(State(p): State<Peers>, Path(who): Path<String>, Query(q): Query<Since>) -> Json<Value> {
    let Some(peer) = p.get(&who) else { return Json(json!([])) };
    let ev = peer.events.lock().unwrap();
    Json(json!({ "next": ev.len(), "events": ev.iter().skip(q.since).cloned().collect::<Vec<_>>() }))
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let net = MemNet::default();
    {
        use relay::{api, config::Limits, masterkey::MasterKey, page::Page, store::Store};
        let store = Store::in_memory(MasterKey::from_bytes(&[5; 32]), Limits::default())?;
        // What `relay owner` would print on Bob's Pi.
        let token = MasterKey::from_bytes(&[5; 32]).owner_token(1);
        eprintln!("the demo Relay's owner code: {}", pharos_id::OwnerCode::new(&relay_onion(), "Bob's Pi", token)?.to_text());
        let owner = api::Owner { token, name: "Bob's Pi".into(), started: pharos_node::system_secs(), data_dir: std::env::temp_dir(), disk_encrypted: false };
        let app = api::router(Arc::new(api::AppState { store, limiter: api::Limiter::new(1000), clock: pharos_node::system_secs, owner: Some(owner) }))
            .merge(relay::page::router(Arc::new(Page::build(&relay_onion(), "Bob's Pi")?)));
        let l = tokio::net::TcpListener::bind(RELAY_HTTP).await?;
        net.route_tcp(&relay_onion(), l.local_addr()?);
        tokio::spawn(async move {
            while let Ok((s, _)) = l.accept().await {
                tokio::spawn(relay::serve_conn(s, app.clone()));
            }
        });
    }
    let mut peers = HashMap::new();
    for (who, name) in [("alice", "Alice"), ("bob", "Bob"), ("carol", "Carol")] {
        let (node, mut rx) = Node::new(NodeState::new(name), net.clone(), pharos_node::system_clock());
        let events = Arc::new(Mutex::new(Vec::new()));
        let ev = events.clone();
        tokio::spawn(async move {
            while let Some(e) = rx.recv().await {
                let v = match e {
                    Event::Message(m) => json!({ "event": "pharos://message", "payload": msg(&m) }),
                    Event::Status { id, status } => json!({ "event": "pharos://status", "payload": { "id": hex(&id), "status": status } }),
                    Event::FriendAdded { .. } | Event::FriendMoved { .. } => json!({ "event": "pharos://friends", "payload": null }),
                    Event::Changed => continue,
                };
                ev.lock().unwrap().push(v);
            }
        });
        let n = node.clone();
        let offline = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let off = offline.clone();
        tokio::spawn(async move {
            loop {
                if !off.load(std::sync::atomic::Ordering::SeqCst) {
                    n.tick().await;
                }
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            }
        });
        peers.insert(who.to_string(), Peer { node, offline, events, owner: Mutex::new(None) });
    }
    let _ = Status::Queued;
    let app = Router::new()
        .route("/call/{who}/{cmd}", post(call))
        .route("/events/{who}", get(events))
        .layer(axum::middleware::from_fn(cors))
        .with_state(Arc::new(peers));
    let l = tokio::net::TcpListener::bind("127.0.0.1:8977").await?;
    eprintln!("demo bridge on http://127.0.0.1:8977; Relay {} with its page on http://{RELAY_HTTP}/", relay_onion());
    axum::serve(l, app).await?;
    Ok(())
}

async fn cors(req: axum::extract::Request, next: axum::middleware::Next) -> axum::response::Response {
    use axum::response::IntoResponse;
    if req.method() == axum::http::Method::OPTIONS {
        let mut r = ().into_response();
        allow(&mut r);
        return r;
    }
    let mut r = next.run(req).await;
    allow(&mut r);
    r
}

fn allow(r: &mut axum::response::Response) {
    let h = r.headers_mut();
    h.insert("access-control-allow-origin", "*".parse().unwrap());
    h.insert("access-control-allow-headers", "content-type".parse().unwrap());
}
