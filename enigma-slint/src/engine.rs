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

/// A picture made small enough to send.
#[derive(Debug)]
pub struct Fitted {
    pub mime: &'static str,
    pub data: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// The longest side a sent picture keeps, and the one below which shrinking gives up.
const SEND_SIDE: u32 = 1920;
const MIN_SIDE: u32 = 160;
const QUALITIES: [u8; 5] = [86, 76, 66, 56, 46];
/// The longest side a picture is shown at.
const SHOW_SIDE: u32 = 1024;

/// Decode with bounds: a picture comes from a friend, and a small file can
/// claim to be enormous.
fn decode(bytes: &[u8]) -> Result<image::DynamicImage> {
    use image::ImageDecoder;
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16384);
    limits.max_image_height = Some(16384);
    limits.max_alloc = Some(256 * 1024 * 1024);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(|_| anyhow!("not a PNG, JPEG or WebP picture"))?;
    let turn = decoder.orientation().unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut img = image::DynamicImage::from_decoder(decoder).map_err(|_| anyhow!("the picture could not be read"))?;
    img.apply_orientation(turn);
    Ok(img)
}

/// Make a picture small enough to send whole (`pharos_wire::MAX_IMAGE_BYTES`,
/// 192 KiB), as `enigma/src/friends/shrink.ts` does: quality steps down
/// first, then the size. It is always encoded anew, so nothing a camera wrote
/// beside the pixels (place, time, device) is sent. A small PNG stays a PNG;
/// anything else becomes a JPEG on white.
pub fn fit_picture(bytes: &[u8]) -> Result<Fitted> {
    let max = pharos_wire::MAX_IMAGE_BYTES;
    let img = decode(bytes)?;
    let (w0, h0) = (img.width(), img.height());
    if bytes.starts_with(b"\x89PNG") && w0.max(h0) <= SEND_SIDE {
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png)?;
        if out.get_ref().len() <= max {
            return Ok(Fitted { mime: "image/png", data: out.into_inner(), width: w0, height: h0 });
        }
    }
    // JPEG has no transparency: put the picture on white.
    let mut flat = image::RgbImage::from_pixel(w0, h0, image::Rgb([255, 255, 255]));
    for (to, from) in flat.pixels_mut().zip(img.to_rgba8().pixels()) {
        let a = from[3] as u32;
        for c in 0..3 {
            to[c] = ((from[c] as u32 * a + 255 * (255 - a)) / 255) as u8;
        }
    }
    let mut scale = (SEND_SIDE as f64 / w0.max(h0) as f64).min(1.0);
    loop {
        let (w, h) = (((w0 as f64 * scale).round() as u32).max(1), ((h0 as f64 * scale).round() as u32).max(1));
        let sized = if (w, h) == (w0, h0) { flat.clone() } else { image::imageops::resize(&flat, w, h, image::imageops::FilterType::Lanczos3) };
        for q in QUALITIES {
            let mut data = Vec::new();
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut data, q).encode_image(&sized)?;
            if data.len() <= max {
                return Ok(Fitted { mime: "image/jpeg", data, width: w, height: h });
            }
        }
        scale *= 0.75;
        if (w0.max(h0) as f64 * scale) < MIN_SIDE as f64 {
            bail!("the picture is too large to send");
        }
    }
}

/// A picture file made sendable.
pub fn fit_picture_file(path: &Path) -> Result<Fitted> {
    let size = std::fs::metadata(path).map_err(|e| anyhow!("cannot open the picture: {e}"))?.len();
    if size > PICTURE_MAX {
        bail!("the picture is too large (over 32 MiB)");
    }
    fit_picture(&std::fs::read(path)?)
}

/// A message's picture as pixels to show: width, height, RGBA.
pub fn show_picture(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>)> {
    let img = decode(bytes)?;
    let img = if img.width().max(img.height()) > SHOW_SIDE { img.thumbnail(SHOW_SIDE, SHOW_SIDE) } else { img };
    let rgba = img.to_rgba8();
    Ok((rgba.width(), rgba.height(), rgba.into_raw()))
}

/// The bytes of a message's picture (`id` as in [`MsgLine`]).
pub fn picture_bytes<N: Net>(node: &Node<N>, id: &str) -> Option<Vec<u8>> {
    Some(node.image(&parse_fp(id).ok()?)?.1)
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
    /// A picture: its bytes come from [`picture_bytes`].
    pub picture: bool,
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
            picture: m.image.is_some(),
            text: m.text,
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
/// pairs by card and answers every message; asked for a "picture" she sends one.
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
                            if m.image.is_some() {
                                let _ = a.send(&m.friend, "A picture. Thank you.").await;
                            } else if m.text.to_lowercase().contains("picture") {
                                // Ask Ada for a picture and she sends one.
                                if let Ok(png) = pharos_qr::png(&m.text) {
                                    let _ = a.send_image(&m.friend, "image/png", png).await;
                                }
                            } else {
                                let _ = a.send(&m.friend, &format!("Got it: \u{201c}{}\u{201d}", m.text)).await;
                            }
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
