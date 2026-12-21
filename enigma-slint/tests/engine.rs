//! The trial's engine layer without a window: two Enigmas on a network in
//! memory, each with its own vault on disk.

use enigma_slint::engine::{self, read_picture, take_code, Session, Taken, Vault};
use pharos_node::net::MemNet;
use pharos_node::Event;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;

/// Argon2id near its floor: these tests are not about its cost.
const CHEAP: gervasius::KdfParams = gervasius::KdfParams { m_cost_kib: 64, t_cost: 1, p_cost: 1, out_len: 32 };
const ROUND: Duration = Duration::from_millis(200);

struct Peer {
    vault: Vault,
    session: Arc<Session<MemNet>>,
    events: mpsc::UnboundedReceiver<Event>,
}

fn peer(dir: &std::path::Path, net: &MemNet, name: &str) -> Peer {
    let vault = Vault::open(dir).unwrap();
    if vault.exists() {
        vault.unlock("pass").unwrap();
    } else {
        vault.setup("pass", CHEAP).unwrap();
    }
    let (tx, events) = mpsc::unbounded_channel();
    let session = Session::start(vault.clone(), net.clone(), name, ROUND, move |_, e| {
        let _ = tx.send(e);
    })
    .unwrap();
    Peer { vault, session, events }
}

async fn wait_for(events: &mut mpsc::UnboundedReceiver<Event>, what: impl Fn(&Event) -> bool) -> Event {
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let e = events.recv().await.expect("the session ended");
            if what(&e) {
                return e;
            }
        }
    })
    .await
    .expect("the event did not come")
}

#[test]
fn the_vault_opens_only_with_its_passphrase() {
    let dir = tempfile::tempdir().unwrap();
    let vault = Vault::open(dir.path()).unwrap();
    assert!(!vault.exists());
    assert!(vault.setup("", CHEAP).is_err());
    vault.setup("pass", CHEAP).unwrap();
    assert!(vault.exists());
    vault.lock();
    assert_eq!(vault.unlock("other").unwrap_err().to_string(), "wrong passphrase");
    vault.unlock("pass").unwrap();
    drop(vault);
    let again = Vault::open(dir.path()).unwrap();
    assert!(again.exists());
    again.unlock("pass").unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn friends_pair_from_a_picture_of_the_code_and_write() {
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let net = MemNet::default();
    let mut ada = peer(da.path(), &net, "Ada");
    let mut bob = peer(db.path(), &net, "Bob");

    // Ada saves her pairing code as a PNG; Bob opens that picture.
    let code = ada.session.node.my_pair_code().await.unwrap();
    let picture = db.path().join("ada.png");
    std::fs::write(&picture, pharos_qr::png(&code).unwrap()).unwrap();
    let read = read_picture(&picture).unwrap();
    assert_eq!(read, code);
    assert_eq!(take_code(&bob.vault, &bob.session.node, &read).await.unwrap(), Taken::Friend { name: "Ada".into(), reply: None });
    wait_for(&mut ada.events, |e| matches!(e, Event::FriendAdded { .. })).await;

    let ada_row = &engine::friend_lines(&bob.session.node)[0];
    assert_eq!((ada_row.name.as_str(), ada_row.initial.as_str(), ada_row.needs_pairing), ("Ada", "A", false));

    let ada_fp = pharos_node::parse_fp(&ada_row.id).unwrap();
    bob.session.node.send(&ada_fp, "hello").await.unwrap();
    wait_for(&mut ada.events, |e| matches!(e, Event::Message(m) if m.text == "hello")).await;
    wait_for(&mut bob.events, |e| matches!(e, Event::Status { status: pharos_node::Status::Delivered, .. })).await;

    let bob_id = engine::friend_lines(&ada.session.node)[0].id.clone();
    let at_ada = engine::msg_lines(&ada.session.node, &bob_id);
    assert_eq!((at_ada[0].text.as_str(), at_ada[0].mine, at_ada[0].status.as_str()), ("hello", false, ""));
    let at_bob = engine::msg_lines(&bob.session.node, &ada_row.id);
    assert_eq!((at_bob[0].mine, at_bob[0].status.as_str()), (true, "delivered"));

    // Lock and unlock: friends and messages are in the vault.
    bob.session.stop();
    bob.vault.lock();
    drop(bob);
    let bob = peer(db.path(), &net, "ignored: the name is already saved");
    assert_eq!(bob.session.node.name(), "Bob");
    assert_eq!(engine::msg_lines(&bob.session.node, &ada_row.id).len(), 1);
    ada.session.stop();
    bob.session.stop();
}

#[tokio::test(flavor = "multi_thread")]
async fn what_is_not_a_code_or_not_a_picture_of_one_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let p = peer(dir.path(), &MemNet::default(), "Ada");
    assert!(take_code(&p.vault, &p.session.node, "hello").await.unwrap_err().to_string().contains("not a Pharos code"));
    assert!(take_code(&p.vault, &p.session.node, "pharos-pair:AAAA").await.is_err());
    assert!(take_code(&p.vault, &p.session.node, "pharos-relay:AAAA").await.is_err());

    let text = dir.path().join("note.png");
    std::fs::write(&text, b"not a picture").unwrap();
    assert!(read_picture(&text).unwrap_err().to_string().contains("not a PNG"));
    assert!(read_picture(&dir.path().join("missing.png")).unwrap_err().to_string().contains("cannot open"));
    p.session.stop();
}

/// A picture with detail in it, so it does not compress to nothing.
fn noisy(w: u32, h: u32) -> image::RgbaImage {
    let mut seed = 7u32;
    image::RgbaImage::from_fn(w, h, |x, y| {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let n = (seed >> 24) as u8 / 4;
        image::Rgba([(x / 8) as u8 ^ n, (y / 8) as u8 ^ n, ((x + y) / 16) as u8, 255])
    })
}

fn encoded(img: &image::RgbaImage, format: image::ImageFormat) -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    if format == image::ImageFormat::Jpeg {
        image::DynamicImage::ImageRgba8(img.clone()).to_rgb8().write_to(&mut out, format).unwrap();
    } else {
        img.write_to(&mut out, format).unwrap();
    }
    out.into_inner()
}

#[test]
fn a_picture_is_made_small_enough_to_send() {
    let max = pharos_wire::MAX_IMAGE_BYTES;

    // A phone photo: far over the limit, and larger than is kept.
    let photo = encoded(&noisy(3000, 2000), image::ImageFormat::Jpeg);
    assert!(photo.len() > max);
    let f = engine::fit_picture(&photo).unwrap();
    assert_eq!(f.mime, "image/jpeg");
    assert!(f.data.len() <= max, "{} bytes", f.data.len());
    assert!(f.width <= 1920 && f.width >= 160 && f.width * 2 == f.height * 3);
    let (w, h, rgba) = engine::show_picture(&f.data).unwrap();
    assert_eq!((w.max(h) <= 1024, rgba.len()), (true, (w * h * 4) as usize));

    // A small PNG stays a PNG, pixel for pixel.
    let small = noisy(64, 48);
    let f = engine::fit_picture(&encoded(&small, image::ImageFormat::Png)).unwrap();
    assert_eq!((f.mime, f.width, f.height), ("image/png", 64, 48));
    assert_eq!(engine::show_picture(&f.data).unwrap().2, small.into_raw());

    // A small WebP is sent as a JPEG.
    let f = engine::fit_picture(&encoded(&noisy(200, 100), image::ImageFormat::WebP)).unwrap();
    assert_eq!(f.mime, "image/jpeg");

    assert!(engine::fit_picture(b"not a picture").is_err());
}

#[test]
fn what_a_camera_wrote_beside_the_pixels_is_not_sent() {
    // A JPEG with an EXIF block naming a place, small enough to go as it is.
    let jpeg = encoded(&noisy(120, 80), image::ImageFormat::Jpeg);
    let secret = b"Exif\0\0GPS-52.2297N-21.0122E";
    let mut tagged = jpeg[..2].to_vec();
    tagged.extend([0xFF, 0xE1]);
    tagged.extend(((secret.len() + 2) as u16).to_be_bytes());
    tagged.extend(secret);
    tagged.extend(&jpeg[2..]);
    assert!(tagged.windows(8).any(|w| w == b"52.2297N"));

    let f = engine::fit_picture(&tagged).unwrap();
    assert!(!f.data.windows(8).any(|w| w == b"52.2297N"));
    assert!(!f.data.windows(4).any(|w| w == b"Exif"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_picture_file_is_sent_and_shown_at_the_friend() {
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let net = MemNet::default();
    let mut ada = peer(da.path(), &net, "Ada");
    let mut bob = peer(db.path(), &net, "Bob");
    let code = ada.session.node.my_pair_code().await.unwrap();
    take_code(&bob.vault, &bob.session.node, &code).await.unwrap();
    wait_for(&mut ada.events, |e| matches!(e, Event::FriendAdded { .. })).await;
    let ada_id = engine::friend_lines(&bob.session.node)[0].id.clone();
    let ada_fp = pharos_node::parse_fp(&ada_id).unwrap();

    let file = db.path().join("photo.jpg");
    std::fs::write(&file, encoded(&noisy(2400, 1800), image::ImageFormat::Jpeg)).unwrap();
    let f = engine::fit_picture_file(&file).unwrap();
    bob.session.node.send_image(&ada_fp, f.mime, f.data.clone()).await.unwrap();
    wait_for(&mut ada.events, |e| matches!(e, Event::Message(m) if m.image.is_some())).await;
    wait_for(&mut bob.events, |e| matches!(e, Event::Status { status: pharos_node::Status::Delivered, .. })).await;

    let bob_id = engine::friend_lines(&ada.session.node)[0].id.clone();
    let line = engine::msg_lines(&ada.session.node, &bob_id).remove(0);
    assert!(line.picture && !line.mine);
    let bytes = engine::picture_bytes(&ada.session.node, &line.id).unwrap();
    assert_eq!(bytes, f.data);
    let (w, h, _) = engine::show_picture(&bytes).unwrap();
    assert_eq!(w * 3, h * 4);
    ada.session.stop();
    bob.session.stop();
}

#[tokio::test(flavor = "multi_thread")]
async fn the_owners_code_gives_the_relay_and_its_status() {
    let dir = tempfile::tempdir().unwrap();
    let net = MemNet::default();
    let (code, owner_code) = engine::demo::relay(&net).await.unwrap();
    let p = peer(dir.path(), &net, "Ada");
    let node = &p.session.node;

    // The public code: the Relay is used, its status is not ours to read.
    assert_eq!(take_code(&p.vault, node, &code).await.unwrap(), Taken::Relay);
    let onion = node.relay().unwrap();
    assert!(engine::owner_key(&p.vault, node).is_none());
    assert!(engine::relay_status(&p.vault, node).await.unwrap_err().to_string().contains("owner's code"));

    // Its code can be shown again, name and all, and reads back from its picture.
    assert_eq!(engine::relay_code(&p.vault, node).unwrap(), code);
    let picture = dir.path().join("relay.png");
    std::fs::write(&picture, pharos_qr::png(&code).unwrap()).unwrap();
    assert_eq!(read_picture(&picture).unwrap(), code);

    // The owner's code: the same Relay, and now the status.
    engine::set_relay(&p.vault, node, &owner_code).await.unwrap();
    assert_eq!(node.relay().unwrap(), onion);
    let s = engine::relay_status(&p.vault, node).await.unwrap();
    assert_eq!((s.name.as_str(), s.messages, s.disk_encrypted), ("Demo Pi", 0, false));

    // Its bare address again keeps the key; no Relay drops it, for good.
    engine::set_relay(&p.vault, node, &onion).await.unwrap();
    assert!(engine::owner_key(&p.vault, node).is_some());
    // What is shown is always the public code, never the owner's.
    assert_eq!(engine::relay_code(&p.vault, node).unwrap(), code);
    engine::set_relay(&p.vault, node, "").await.unwrap();
    assert_eq!((node.relay(), engine::relay_code(&p.vault, node)), (None, None));
    engine::set_relay(&p.vault, node, &code).await.unwrap();
    assert!(engine::owner_key(&p.vault, node).is_none());
    p.session.stop();
}

#[test]
fn a_status_reads_as_lines_with_what_needs_care_marked() {
    let mut s = pharos_node::relay::Status {
        name: "Pi".into(), version: "0.1.0".into(), up_secs: 3 * 86400 + 4 * 3600 + 59, mailboxes: 2, messages: 7, message_bytes: 1536 * 1024,
        oldest_message_secs: Some(5 * 3600 + 12 * 60), records: 3, pairings: 1, max_mailboxes: 10000, message_ttl_days: 14,
        database_bytes: 9 * 1024 * 1024, disk_free_bytes: Some(20 * 1024 * 1024 * 1024), disk_encrypted: true,
    };
    let lines = engine::status_lines(&s);
    let value = |label: &str| lines.iter().find(|l| l.label == label).unwrap().value.clone();
    assert_eq!(value("Running"), "Pi, version 0.1.0, up for 3 d 4 h");
    assert_eq!(value("Waiting"), "7 messages (1.5 MB). The oldest has waited 5 h 12 min; one is dropped after 14 days.");
    assert_eq!(value("Disk"), "Database 9.0 MB, 20 GB free.");
    assert!(lines.iter().all(|l| !l.warn));

    s.disk_encrypted = false;
    s.disk_free_bytes = Some(100 * 1024 * 1024);
    s.oldest_message_secs = None;
    s.messages = 0;
    s.message_bytes = 0;
    let lines = engine::status_lines(&s);
    assert_eq!(lines.iter().filter(|l| l.warn).map(|l| l.label.as_str()).collect::<Vec<_>>(), ["Disk", "Encryption"]);
    assert_eq!(lines[1].value, "0 messages (0 B).");
    assert_eq!((engine::span_text(59), engine::bytes_text(1023)), ("0 min".into(), "1023 B".into()));
}
