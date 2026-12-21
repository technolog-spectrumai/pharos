//! What the window stands on, with no window in it: the vault, the running
//! engine, and the plain rows the screens show. Tested without a display.
//!
//! The layout in the vault is the Tauri app's (`enigma/src-tauri/src/pharos.rs`):
//! the engine's state under `pharos/state`, picture bytes under
//! `pharos-img/<message id>`, Tor's own files in `pharos-tor/` beside the vault.

use anyhow::{anyhow, bail, Result};
use pharos_node::net::Net;
use pharos_node::{parse_fp, Event, Node, State, Status};
use protasius::{MigrationPlan, Protasius, ProtasiusError, UnlockOutcome};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const NS: &str = "pharos";
const KEY: &str = "state";
const IMG_NS: &str = "pharos-img";

/// Argon2id costs for a new vault: `enigma/src-tauri/build_config.yaml`.
pub const KDF: gervasius::KdfParams = gervasius::KdfParams { m_cost_kib: 65536, t_cost: 3, p_cost: 4, out_len: 32 };

/// The largest picture file looked at for a QR code.
const PICTURE_MAX: u64 = 32 * 1024 * 1024;

/// A profile's sealed store.
#[derive(Clone)]
pub struct Vault {
    dir: PathBuf,
    store: Arc<Mutex<Protasius>>,
}

impl Vault {
    pub fn open(dir: &Path) -> Result<Self> {
        std::fs::create_dir_all(dir)?;
        let store = Protasius::open(dir.to_path_buf()).map_err(|e| anyhow!("{e}"))?;
        Ok(Vault { dir: dir.to_path_buf(), store: Arc::new(Mutex::new(store)) })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn exists(&self) -> bool {
        self.store.lock().unwrap().status().exists
    }

    pub fn setup(&self, passphrase: &str, kdf: gervasius::KdfParams) -> Result<()> {
        if passphrase.is_empty() {
            bail!("choose a passphrase");
        }
        self.store.lock().unwrap().setup_with_kdf(passphrase, kdf, &MigrationPlan::default()).map_err(|e| anyhow!("{e}"))
    }

    pub fn unlock(&self, passphrase: &str) -> Result<()> {
        match self.store.lock().unwrap().unlock(passphrase) {
            Ok(UnlockOutcome::Unlocked) => Ok(()),
            // The trial keeps its own profile and has no screen to set a panic
            // code, so this cannot be reached; it must not look like success.
            Ok(UnlockOutcome::Panic) => bail!("this trial build does not handle the panic code"),
            Err(ProtasiusError::WrongPassphrase) => bail!("wrong passphrase"),
            Err(e) => bail!("{e}"),
        }
    }

    pub fn lock(&self) {
        self.store.lock().unwrap().lock();
    }

    fn get(&self, ns: &str, key: &str) -> Result<Option<Vec<u8>>> {
        self.store.lock().unwrap().get(ns, key).map_err(|e| anyhow!("{e}"))
    }

    fn put(&self, ns: &str, key: &str, val: &[u8]) -> Result<()> {
        self.store.lock().unwrap().put(ns, key, val).map_err(|e| anyhow!("{e}"))
    }
}

impl pharos_node::Blobs for Vault {
    fn put(&self, id: &[u8; 16], data: &[u8]) {
        let _ = Vault::put(self, IMG_NS, &pharos_node::hex(id), data);
    }
    fn get(&self, id: &[u8; 16]) -> Option<Vec<u8>> {
        Vault::get(self, IMG_NS, &pharos_node::hex(id)).ok().flatten()
    }
    fn remove(&self, id: &[u8; 16]) {
        let _ = self.store.lock().unwrap().delete(IMG_NS, &pharos_node::hex(id));
    }
}

/// The engine while the vault is open.
pub struct Session<N: Net> {
    pub node: Node<N>,
    vault: Vault,
    tasks: Mutex<Vec<tokio::task::JoinHandle<()>>>,
}

impl<N: Net> Session<N> {
    /// Load or create the state, save every change, run a background round
    /// every `round`. `on_event` hears everything but `Changed`. Needs a tokio
    /// runtime.
    pub fn start(vault: Vault, net: N, name: &str, round: Duration, on_event: impl Fn(&Node<N>, Event) + Send + 'static) -> Result<Arc<Self>> {
        let state = match vault.get(NS, KEY)? {
            Some(b) => State::from_bytes(&b)?,
            None => State::new(Some(name.trim()).filter(|n| !n.is_empty()).unwrap_or("Enigma")),
        };
        vault.put(NS, KEY, &state.to_bytes())?;
        let (node, mut events) = Node::with_blobs(state, net, pharos_node::system_clock(), Arc::new(vault.clone()));

        let (v, n) = (vault.clone(), node.clone());
        let forward = tokio::spawn(async move {
            while let Some(e) = events.recv().await {
                match e {
                    Event::Changed => {
                        let _ = v.put(NS, KEY, &n.snapshot());
                    }
                    other => on_event(&n, other),
                }
            }
        });
        let n = node.clone();
        let rounds = tokio::spawn(async move {
            loop {
                n.tick().await;
                tokio::time::sleep(round).await;
            }
        });
        Ok(Arc::new(Session { node, vault, tasks: Mutex::new(vec![forward, rounds]) }))
    }

    /// Before the vault locks: hosting ends, the state is saved.
    pub fn stop(&self) {
        self.node.stop_listeners();
        let _ = self.vault.put(NS, KEY, &self.node.snapshot());
        for t in self.tasks.lock().unwrap().drain(..) {
            t.abort();
        }
    }
}

/// What a scanned or pasted code did.
#[derive(Debug, PartialEq, Eq)]
pub enum Taken {
    /// A friend's pairing code or card. `reply` is to be shown to the friend
    /// when it could not be handed over by itself.
    Friend { name: String, reply: Option<String> },
    /// A friend's reply to our card.
    Reply,
    /// A Relay code: this Enigma now uses that Relay.
    Relay,
}

/// One entry for every code Enigma reads, from the camera, a picture or the
/// clipboard: a pairing code, a card, a reply, a Relay code.
pub async fn take_code<N: Net>(node: &Node<N>, text: &str) -> Result<Taken> {
    let text = text.trim();
    let lower = text.to_ascii_lowercase();
    if lower.starts_with(pharos_id::PAIR_PREFIX) || lower.starts_with(pharos_id::CARD_PREFIX) {
        let s = node.scan(text).await?;
        Ok(Taken::Friend { name: s.name, reply: s.reply })
    } else if lower.starts_with(pharos_id::REPLY_PREFIX) {
        node.accept_reply(text)?;
        Ok(Taken::Reply)
    } else if lower.starts_with(pharos_id::RELAY_PREFIX) {
        let target = pharos_node::parse_relay(text)?.ok_or_else(|| anyhow!("that Relay code is empty"))?;
        node.set_relay(Some(target.onion)).await?;
        Ok(Taken::Relay)
    } else {
        bail!("that is not a Pharos code (pharos-pair:, pharos-card:, pharos-reply: or pharos-relay:)")
    }
}

/// The text of the QR code in a picture file (PNG, JPEG or WebP).
pub fn read_picture(path: &Path) -> Result<String> {
    let size = std::fs::metadata(path).map_err(|e| anyhow!("cannot open the picture: {e}"))?.len();
    if size > PICTURE_MAX {
        bail!("the picture is too large (over 32 MiB)");
    }
    pharos_qr::read_image(&std::fs::read(path)?)
}

/// A friend, as the list shows them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FriendLine {
    pub id: String,
    pub name: String,
    pub fingerprint: String,
    pub note: String,
    /// For the round badge beside the name.
    pub initial: String,
    pub needs_pairing: bool,
}

/// A message, as the conversation shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MsgLine {
    pub id: String,
    pub text: String,
    pub mine: bool,
    pub time: String,
    pub status: String,
}

pub fn friend_lines<N: Net>(node: &Node<N>) -> Vec<FriendLine> {
    node.friends()
        .into_iter()
        .map(|f| {
            let note = if f.needs_pairing {
                "pair again".to_string()
            } else if f.relay.is_some() {
                "has a Relay".to_string()
            } else {
                "direct only".to_string()
            };
            let initial = f.name.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_else(|| "?".into());
            FriendLine { id: f.id, name: f.name, fingerprint: f.fingerprint, note, initial, needs_pairing: f.needs_pairing }
        })
        .collect()
}

pub fn msg_lines<N: Net>(node: &Node<N>, friend: &str) -> Vec<MsgLine> {
    let Ok(fp) = parse_fp(friend) else { return Vec::new() };
    node.messages(&fp)
        .into_iter()
        .map(|m| MsgLine {
            id: pharos_node::hex(&m.id),
            text: if m.image.is_some() { "[picture]".into() } else { m.text },
            mine: m.status != Status::Received,
            time: clock_time(m.sent_ms),
            status: status_word(m.status).into(),
        })
        .collect()
}

pub fn status_word(s: Status) -> &'static str {
    match s {
        Status::Queued => "waiting",
        Status::OnRelay => "on their Relay",
        Status::Delivered => "delivered",
        Status::Received => "",
    }
}

fn clock_time(ms: u64) -> String {
    use chrono::TimeZone;
    match chrono::Local.timestamp_millis_opt(ms as i64) {
        chrono::LocalResult::Single(t) => t.format("%H:%M").to_string(),
        _ => String::new(),
    }
}

/// `--demo`: a friend living in this process, on a network in memory. She
/// pairs by card and answers every message.
pub mod demo {
    use super::*;
    use pharos_node::net::MemNet;

    const ADA: &str = "demo-ada";

    pub async fn friend(vault: &Vault, net: MemNet, me: &Node<MemNet>) -> Result<()> {
        let saved = vault.get(NS, ADA)?;
        let fresh = saved.is_none();
        let state = match saved {
            Some(b) => State::from_bytes(&b)?,
            None => State::new("Ada"),
        };
        let (ada, mut events) = Node::new(state, net, pharos_node::system_clock());
        ada.refresh_listeners().await?;
        if fresh {
            let scanned = me.scan(&ada.my_card()?).await?;
            if let Some(reply) = scanned.reply {
                ada.accept_reply(&reply)?;
            }
            vault.put(NS, ADA, &ada.snapshot())?;
        }
        let (v, a) = (vault.clone(), ada.clone());
        tokio::spawn(async move {
            while let Some(e) = events.recv().await {
                match e {
                    Event::Changed => {
                        let _ = v.put(NS, ADA, &a.snapshot());
                    }
                    Event::Message(m) if m.status == Status::Received => {
                        let a = a.clone();
                        tokio::spawn(async move {
                            tokio::time::sleep(Duration::from_millis(900)).await;
                            let _ = a.send(&m.friend, &format!("Got it: \u{201c}{}\u{201d}", m.text)).await;
                        });
                    }
                    _ => {}
                }
            }
        });
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(2)).await;
                ada.tick().await;
            }
        });
        Ok(())
    }
}
