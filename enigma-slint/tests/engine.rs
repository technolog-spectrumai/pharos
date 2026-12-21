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
    assert_eq!(take_code(&bob.session.node, &read).await.unwrap(), Taken::Friend { name: "Ada".into(), reply: None });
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
    assert!(take_code(&p.session.node, "hello").await.unwrap_err().to_string().contains("not a Pharos code"));
    assert!(take_code(&p.session.node, "pharos-pair:AAAA").await.is_err());
    assert!(take_code(&p.session.node, "pharos-relay:AAAA").await.is_err());

    let text = dir.path().join("note.png");
    std::fs::write(&text, b"not a picture").unwrap();
    assert!(read_picture(&text).unwrap_err().to_string().contains("not a PNG"));
    assert!(read_picture(&dir.path().join("missing.png")).unwrap_err().to_string().contains("cannot open"));
    p.session.stop();
}
