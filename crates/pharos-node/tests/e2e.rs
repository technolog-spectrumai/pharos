//! Two (or three) nodes on an in-process network, with and without a real
//! Relay on loopback: pairing, direct delivery, the outbox, the mailbox,
//! the directory, restarts, and hostile input.

use pharos_node::net::{MemNet, Net};
use pharos_node::{Event, Node, State, Status};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::io::AsyncWriteExt;

/// One clock per test, shared by its nodes and its Relay.
#[derive(Clone)]
struct T(Arc<AtomicU64>);
impl T {
    fn new() -> Self {
        T(Arc::new(AtomicU64::new(1_790_000_000)))
    }
    fn clock(&self) -> pharos_node::Clock {
        let t = self.0.clone();
        Arc::new(move || t.load(Ordering::SeqCst))
    }
    fn add(&self, s: u64) {
        self.0.fetch_add(s, Ordering::SeqCst);
    }
}

fn node(net: &MemNet, t: &T, name: &str) -> Node<MemNet> {
    let (n, mut rx) = Node::new(State::new(name), net.clone(), t.clock());
    tokio::spawn(async move { while rx.recv().await.is_some() {} });
    n
}

/// A real Relay (the library behind the binary) on loopback, reachable as `onion`.
async fn relay(net: &MemNet, onion: &str) {
    relay_with_page(net, onion, None).await
}

/// …with its page (the code for Enigma), as `serve` adds it once Tor gave it an address.
async fn relay_with_page(net: &MemNet, onion: &str, page: Option<&str>) {
    use relay::{api, config::Limits, masterkey::MasterKey, page::Page, store::Store};
    let limits = Limits::default();
    let store = Store::in_memory(MasterKey::from_bytes(&[5; 32]), limits.clone()).unwrap();
    let owner = api::Owner {
        token: MasterKey::from_bytes(&[5; 32]).owner_token(1),
        name: page.unwrap_or("Relay").to_string(),
        started: pharos_node::system_secs(),
        data_dir: std::env::temp_dir(),
        disk_encrypted: false,
    };
    let mut app = api::router(Arc::new(api::AppState { store, limiter: api::Limiter::new(1000), clock: pharos_node::system_secs, owner: Some(owner) }));
    if let Some(name) = page {
        app = app.merge(relay::page::router(Arc::new(Page::build(onion, name).unwrap())));
    }
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    net.route_tcp(onion, l.local_addr().unwrap());
    tokio::spawn(async move {
        loop {
            let (s, _) = l.accept().await.unwrap();
            tokio::spawn(relay::serve_conn(s, app.clone()));
        }
    });
}

/// An acknowledgement sent with no message after it is handled by the other
/// side in its own time.
async fn eventually(f: impl Fn() -> bool) {
    for _ in 0..100 {
        if f() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!("never happened");
}

async fn pair_by_text(a: &Node<MemNet>, b: &Node<MemNet>) {
    let card = a.my_card().unwrap();
    let scanned = b.scan_card(&card).await.unwrap();
    a.accept_reply(&scanned.reply.expect("no Relay: the reply is shown")).unwrap();
}

/// The QR path: a short code, the card and the reply over the owner's pairing onion.
#[tokio::test(flavor = "multi_thread")]
async fn pairing_by_code_fetches_the_card_over_the_pairing_onion() {
    let (net, t) = (MemNet::default(), T::new());
    let (alice, bob, carol) = (node(&net, &t, "Alice"), node(&net, &t, "Bob"), node(&net, &t, "Carol"));
    for n in [&alice, &bob, &carol] {
        n.set_pairing_patience(0);
    }
    let code = alice.my_pair_code().await.unwrap();
    assert!(code.len() <= 100, "fits a small QR code: {}", code.len());
    assert!(alice.my_card().unwrap().len() > 3000, "the whole card does not");
    assert_eq!(alice.my_pair_code().await.unwrap(), code, "the same code until it is used");
    alice.refresh_pairing().await.unwrap();
    let onion = alice.debug_pairing_onion().unwrap();

    // A QR reader may upper-case it.
    let s = bob.scan(&code.to_uppercase()).await.unwrap();
    assert_eq!((s.name.as_str(), s.reply), ("Alice", None));
    assert_eq!(alice.friends()[0].name, "Bob");
    assert_eq!(alice.friends()[0].fingerprint, bob.fingerprint_words());

    // The friendship works.
    alice.refresh_listeners().await.unwrap();
    bob.send(&alice.fingerprint(), "hello").await.unwrap();
    assert_eq!(alice.messages(&bob.fingerprint())[0].text, "hello");

    // The code is spent: its onion is gone, and the next code is another one.
    assert_eq!(alice.debug_pairing_onion(), None);
    assert!(net.dial(&onion).await.is_err());
    assert!(carol.scan(&code).await.unwrap_err().to_string().contains("does not answer"));
    let next = alice.my_pair_code().await.unwrap();
    assert_ne!(next, code);
    alice.refresh_pairing().await.unwrap();
    carol.scan(&next).await.unwrap();
    assert_eq!(alice.friends().len(), 2);

    // Scanning a friend's code again, or one's own, is refused before anything is dialled.
    let again = alice.my_pair_code().await.unwrap();
    assert!(bob.scan(&again).await.unwrap_err().to_string().contains("already a friend"));
    assert!(alice.scan(&again).await.unwrap_err().to_string().contains("your own"));
}

/// A day later an unused code is dead.
#[tokio::test(flavor = "multi_thread")]
async fn an_unused_pairing_code_expires() {
    let (net, t) = (MemNet::default(), T::new());
    let (alice, bob) = (node(&net, &t, "Alice"), node(&net, &t, "Bob"));
    bob.set_pairing_patience(0);
    let code = alice.my_pair_code().await.unwrap();
    alice.refresh_pairing().await.unwrap();
    t.add(pharos_node::PAIR_CODE_TTL);
    alice.refresh_listeners().await.unwrap();
    assert_eq!(alice.debug_pairing_onion(), None);
    assert!(bob.scan(&code).await.is_err());
    assert!(bob.friends().is_empty());
}

/// Whoever photographed the code can host its onion too, but cannot sign the
/// card as the device the code names; and a scanner the owner refuses keeps no friend.
#[tokio::test(flavor = "multi_thread")]
async fn a_pairing_onion_is_no_proof_of_who_hosts_it() {
    use pharos_wire::{read_frame, write_frame};
    let (net, t) = (MemNet::default(), T::new());
    let (alice, bob, mallory) = (node(&net, &t, "Alice"), node(&net, &t, "Bob"), node(&net, &t, "Mallory"));
    bob.set_pairing_patience(0);
    let code = alice.my_pair_code().await.unwrap();
    alice.refresh_pairing().await.unwrap();
    let onion = alice.debug_pairing_onion().unwrap();
    alice.stop_listeners();

    // Mallory hosts Alice's pairing onion and serves her own card.
    let card = mallory.my_card().unwrap();
    let card = pharos_id::ContactCard::from_text(&card, 1_790_000_000).unwrap();
    let mut l = net.host("x", [0; 64], &onion).await.unwrap();
    tokio::spawn(async move {
        while let Some(mut io) = l.incoming.recv().await {
            let _ = read_frame(&mut io).await;
            let _ = write_frame(&mut io, &postcard::to_stdvec(&card).unwrap()).await;
            let _ = read_frame(&mut io).await;
        }
    });
    let err = bob.scan(&code).await.unwrap_err().to_string();
    assert!(err.contains("not signed by the device"), "{err}");
    assert!(bob.friends().is_empty() && mallory.friends().is_empty());

    // Garbage in place of a hello, or of a reply, makes no friend and leaves no card pending.
    let code = alice.my_pair_code().await.unwrap();
    alice.refresh_pairing().await.unwrap();
    let before = alice.snapshot().len();
    let mut io = net.dial(&alice.debug_pairing_onion().unwrap()).await.unwrap();
    write_frame(&mut io, b"hello?").await.unwrap();
    assert!(read_frame(&mut io).await.is_err(), "no card for a stranger's hello");
    let mut io = net.dial(&alice.debug_pairing_onion().unwrap()).await.unwrap();
    write_frame(&mut io, b"pharos/pair/2").await.unwrap();
    read_frame(&mut io).await.unwrap();
    write_frame(&mut io, b"not a reply").await.unwrap();
    assert!(read_frame(&mut io).await.is_err());
    eventually(|| alice.snapshot().len() == before).await;
    assert!(alice.friends().is_empty());
    // The code still works for the friend it was shown to.
    bob.scan(&code).await.unwrap();
    assert_eq!(alice.friends()[0].name, "Bob");
}

/// The two of a pair, the one whose turn the first key change is (the lower fingerprint) first.
fn in_turn_order(a: Node<MemNet>, b: Node<MemNet>) -> (Node<MemNet>, Node<MemNet>) {
    if a.fingerprint() < b.fingerprint() { (a, b) } else { (b, a) }
}

/// Twice a week the keys change, the two taking turns, with both online.
#[tokio::test(flavor = "multi_thread")]
async fn keys_change_in_turns_while_both_are_online() {
    let (net, t) = (MemNet::default(), T::new());
    let (a, b) = (node(&net, &t, "Alice"), node(&net, &t, "Bob"));
    pair_by_text(&a, &b).await;
    let (first, second) = in_turn_order(a, b);
    let (f1, f2) = (first.fingerprint(), second.fingerprint());
    assert_eq!(first.debug_epoch(&f2), Some((1, false)));

    // Not before it is due, and never out of turn.
    t.add(pharos_node::ROTATE_SECS - 1);
    assert_eq!((first.rotate_due(), second.rotate_due()), (0, 0));
    t.add(1);
    assert_eq!(second.rotate_due(), 0, "not the second's turn");
    second.tick().await;
    first.tick().await;
    assert_eq!(first.debug_epoch(&f2), Some((2, false)), "taken into use: the answer opened in the new epoch");
    assert_eq!(second.debug_epoch(&f1), Some((2, false)));
    assert_eq!(first.rotate_due(), 0, "once");

    // Both write in the new epoch.
    first.send(&f2, "one").await.unwrap();
    second.send(&f1, "two").await.unwrap();
    assert_eq!(second.messages(&f1)[0].text, "one");
    assert_eq!(first.messages(&f2).last().unwrap().text, "two");

    // Half a week on it is the other's turn.
    t.add(pharos_node::ROTATE_SECS);
    first.tick().await;
    assert_eq!(first.rotate_due(), 0);
    second.tick().await;
    assert_eq!((first.debug_epoch(&f2), second.debug_epoch(&f1)), (Some((3, false)), Some((3, false))));
    second.send(&f1, "three").await.unwrap();
    assert_eq!(status_of(&second, &f1, "three"), Status::Delivered);
}

/// A key change made while the friend is away waits in their mailbox with the
/// messages around it; until they have it we write in the old epoch, and what
/// they write in the new one tells us they do. A restart in between loses nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_key_change_waits_for_a_friend_who_is_away() {
    let (net, t) = (MemNet::default(), T::new());
    relay(&net, "relay.onion").await;
    let (a, b) = (node(&net, &t, "Alice"), node(&net, &t, "Bob"));
    for n in [&a, &b] {
        n.set_relay(Some("relay.onion".into())).await.unwrap();
    }
    let card = a.my_card().unwrap();
    assert!(b.scan_card(&card).await.unwrap().reply.is_none());
    a.poll_pairings().await.unwrap();
    let (first, second) = in_turn_order(a, b);
    let (f1, f2) = (first.fingerprint(), second.fingerprint());

    // The second is away (hosts nothing). The first writes, changes keys, writes again.
    first.send(&f2, "before").await.unwrap();
    t.add(pharos_node::ROTATE_SECS);
    first.tick().await;
    assert_eq!(first.debug_epoch(&f2), Some((1, true)), "prepared, not in use");
    first.send(&f2, "after").await.unwrap();
    first.tick().await;
    assert_eq!(status_of(&first, &f2, "after"), Status::OnRelay);

    // The first restarts with the change still waiting.
    let saved = first.snapshot();
    first.stop_listeners();
    drop(first);
    let first = node_from(&net, &t, &saved);
    assert_eq!(first.debug_epoch(&f2), Some((1, true)));

    // The second comes back: both messages and the change, left there once.
    assert_eq!(second.fetch_mailboxes().await.unwrap(), 3);
    let texts: Vec<String> = second.messages(&f1).into_iter().map(|m| m.text).collect();
    assert_eq!(texts, ["before", "after"]);
    assert_eq!(second.debug_epoch(&f1), Some((2, false)));

    // It writes in the new epoch, into the first's mailbox: the first reads it and moves on.
    second.send(&f1, "hello from the new epoch").await.unwrap();
    assert_eq!(first.debug_epoch(&f2), Some((1, true)));
    first.fetch_mailboxes().await.unwrap();
    assert_eq!(first.debug_epoch(&f2), Some((2, false)));
    assert_eq!(first.messages(&f2).last().unwrap().text, "hello from the new epoch");
    eventually(|| status_of(&first, &f2, "after") == Status::Delivered).await;

    // And on: directly, in the new epoch, both ways.
    first.refresh_listeners().await.unwrap();
    second.refresh_listeners().await.unwrap();
    first.send(&f2, "direct").await.unwrap();
    assert_eq!(status_of(&first, &f2, "direct"), Status::Delivered);
    second.send(&f1, "and back").await.unwrap();
    assert_eq!(status_of(&second, &f1, "and back"), Status::Delivered);
}

fn node_from(net: &MemNet, t: &T, saved: &[u8]) -> Node<MemNet> {
    let (n, mut rx) = Node::new(State::from_bytes(saved).unwrap(), net.clone(), t.clock());
    tokio::spawn(async move { while rx.recv().await.is_some() {} });
    n
}

fn status_of(n: &Node<MemNet>, friend: &[u8; 16], text: &str) -> Status {
    n.messages(friend).into_iter().find(|m| m.text == text).unwrap().status
}

#[tokio::test(flavor = "multi_thread")]
async fn without_relay_direct_and_outbox() {
    let net = MemNet::default();
    let t = T::new();
    let (alice, bob) = (node(&net, &t, "Alice"), node(&net, &t, "Bob"));
    pair_by_text(&alice, &bob).await;
    let (fa, fb) = (alice.fingerprint(), bob.fingerprint());
    assert_eq!(alice.friends()[0].name, "Bob");
    assert_eq!(bob.friends()[0].name, "Alice");

    // Both online: delivered at once, acknowledged on the same connection.
    alice.refresh_listeners().await.unwrap();
    bob.refresh_listeners().await.unwrap();
    alice.send(&fb, "hello Bob").await.unwrap();
    assert_eq!(bob.messages(&fa)[0].text, "hello Bob");
    assert_eq!(bob.messages(&fa)[0].status, Status::Received);
    assert_eq!(status_of(&alice, &fb, "hello Bob"), Status::Delivered);

    // Bob offline: it waits in Alice's outbox …
    bob.stop_listeners();
    alice.send(&fb, "are you there?").await.unwrap();
    assert_eq!(status_of(&alice, &fb, "are you there?"), Status::Queued);
    // … and goes when he is back.
    bob.refresh_listeners().await.unwrap();
    alice.deliver_all().await;
    assert_eq!(status_of(&alice, &fb, "are you there?"), Status::Delivered);
    assert_eq!(bob.messages(&fa).len(), 2);

    // Bob answers.
    bob.send(&fa, "yes").await.unwrap();
    assert_eq!(alice.messages(&fb).last().unwrap().text, "yes");
}

#[tokio::test(flavor = "multi_thread")]
async fn rendezvous_onions_move_each_week() {
    let net = MemNet::default();
    let t = T::new();
    let (alice, bob) = (node(&net, &t, "Alice"), node(&net, &t, "Bob"));
    pair_by_text(&alice, &bob).await;
    bob.refresh_listeners().await.unwrap();
    alice.send(&bob.fingerprint(), "week one").await.unwrap();
    t.add(pharos_rendezvous::WEEK_SECS);
    // Bob has not refreshed yet: Alice still finds him on last week's onion.
    alice.send(&bob.fingerprint(), "week two, old onion").await.unwrap();
    assert_eq!(status_of(&alice, &bob.fingerprint(), "week two, old onion"), Status::Delivered);
    bob.refresh_listeners().await.unwrap();
    alice.send(&bob.fingerprint(), "week two, new onion").await.unwrap();
    assert_eq!(status_of(&alice, &bob.fingerprint(), "week two, new onion"), Status::Delivered);
}

#[tokio::test(flavor = "multi_thread")]
async fn with_relay_pairing_mailbox_and_acks() {
    let net = MemNet::default();
    let t = T::new();
    relay(&net, "bobsrelay.onion").await;
    let (alice, bob) = (node(&net, &t, "Alice"), node(&net, &t, "Bob"));
    bob.set_relay(Some("bobsrelay.onion".into())).await.unwrap();

    // Alice scans Bob's card; her reply is left on Bob's Relay, not shown.
    let card = bob.my_card().unwrap();
    let scanned = alice.scan_card(&card).await.unwrap();
    assert!(scanned.reply.is_none());
    assert_eq!(bob.poll_pairings().await.unwrap(), vec![alice.fingerprint()]);
    let (fa, fb) = (alice.fingerprint(), bob.fingerprint());

    // Bob offline: Alice leaves it in his mailbox.
    alice.refresh_listeners().await.unwrap();
    alice.send(&fb, "for later").await.unwrap();
    assert_eq!(status_of(&alice, &fb, "for later"), Status::OnRelay);

    // Bob starts: fetches, and his acknowledgement reaches Alice directly.
    assert_eq!(bob.fetch_mailboxes().await.unwrap(), 1);
    assert_eq!(bob.messages(&fa)[0].text, "for later");
    assert_eq!(bob.fetch_mailboxes().await.unwrap(), 0, "the mailbox was emptied");
    bob.deliver_all().await;
    eventually(|| status_of(&alice, &fb, "for later") == Status::Delivered).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_code_on_a_relay_page_connects_enigma_to_it() {
    let net = MemNet::default();
    let t = T::new();
    let onion = pharos_rendezvous::onion_address(&[3u8; 32]);
    relay_with_page(&net, &onion, Some("Bob's Pi")).await;
    // What Tor Browser shows on the page, and what its download gives.
    let (status, page) = pharos_node::relay::call(&net, &onion, hyper::Method::GET, "/", None, vec![]).await.unwrap();
    assert_eq!(status, 200);
    let (_, txt) = pharos_node::relay::call(&net, &onion, hyper::Method::GET, "/relay.txt", None, vec![]).await.unwrap();
    let code = String::from_utf8(txt.to_vec()).unwrap().trim().to_string();
    assert!(String::from_utf8_lossy(&page).contains(&code));

    // Bob scans it; Enigma reads it and connects.
    let target = pharos_node::parse_relay(&code).unwrap().unwrap();
    assert_eq!(target, pharos_node::RelayTarget { onion: onion.clone(), name: Some("Bob's Pi".into()), owner: None });
    let (alice, bob) = (node(&net, &t, "Alice"), node(&net, &t, "Bob"));
    bob.set_relay(Some(target.onion)).await.unwrap();
    assert_eq!(bob.relay().as_deref(), Some(onion.as_str()));

    // And it works as his Relay: pairing through it, then a message while he is offline.
    let s = alice.scan_card(&bob.my_card().unwrap()).await.unwrap();
    assert!(s.reply.is_none(), "the reply was left on Bob's Relay");
    assert_eq!(bob.poll_pairings().await.unwrap(), vec![alice.fingerprint()]);
    alice.send(&bob.fingerprint(), "via your Pi").await.unwrap();
    assert_eq!(status_of(&alice, &bob.fingerprint(), "via your Pi"), Status::OnRelay);
    assert_eq!(bob.fetch_mailboxes().await.unwrap(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_owners_code_shows_how_full_the_relay_is() {
    let net = MemNet::default();
    let t = T::new();
    let onion = pharos_rendezvous::onion_address(&[3u8; 32]);
    relay_with_page(&net, &onion, Some("Bob's Pi")).await;
    // What `relay owner` prints on the Pi.
    let token = relay::masterkey::MasterKey::from_bytes(&[5; 32]).owner_token(1);
    let code = pharos_id::OwnerCode::new(&onion, "Bob's Pi", token).unwrap().to_text();

    // Bob scans it: it is his Relay, and the key to its status.
    let (alice, bob) = (node(&net, &t, "Alice"), node(&net, &t, "Bob"));
    let target = pharos_node::parse_relay(&code).unwrap().unwrap();
    let key = target.owner.clone().unwrap();
    assert!(bob.relay_status(&key).await.is_err(), "not before it is his Relay");
    bob.set_relay(Some(target.onion)).await.unwrap();
    let empty = bob.relay_status(&key).await.unwrap();
    assert_eq!((empty.name.as_str(), empty.messages, empty.oldest_message_secs), ("Bob's Pi", 0, None));

    // A message waits for him there: the totals say so, and no more.
    let s = alice.scan_card(&bob.my_card().unwrap()).await.unwrap();
    assert!(s.reply.is_none());
    bob.poll_pairings().await.unwrap();
    alice.send(&bob.fingerprint(), "while you were away").await.unwrap();
    let full = bob.relay_status(&key).await.unwrap();
    assert_eq!((full.mailboxes, full.messages), (1, 1));
    assert!(full.message_bytes >= 512 && full.oldest_message_secs.is_some() && full.disk_free_bytes.is_some());

    // The public code, a cancelled code (owner_code raised) and a friend's guess open nothing.
    let old = pharos_node::OwnerKey { onion: onion.clone(), token: relay::masterkey::MasterKey::from_bytes(&[5; 32]).owner_token(2) };
    assert!(bob.relay_status(&old).await.unwrap_err().to_string().contains("does not accept"));
    let (code_404, _) = pharos_node::relay::call(&net, &onion, hyper::Method::GET, "/v1/owner/status", None, vec![]).await.unwrap();
    assert_eq!(code_404, 404);
    // A key for another Relay is never sent to this one.
    let other = pharos_node::OwnerKey { onion: pharos_rendezvous::onion_address(&[4u8; 32]), token };
    assert!(bob.relay_status(&other).await.unwrap_err().to_string().contains("another Relay"));
}

/// A PNG of `n` bytes (a real header, then filler): what the window sends.
fn png(n: usize) -> Vec<u8> {
    let mut v = b"\x89PNG\r\n\x1a\n".to_vec();
    v.resize(n, 0x5a);
    v
}

#[tokio::test(flavor = "multi_thread")]
async fn a_screenshot_goes_whole_directly_and_through_relay() {
    let net = MemNet::default();
    let t = T::new();
    relay(&net, "bobsrelay.onion").await;
    let (alice, bob) = (node(&net, &t, "Alice"), node(&net, &t, "Bob"));
    bob.set_relay(Some("bobsrelay.onion".into())).await.unwrap();
    pair_by_text_or_drop(&bob, &alice).await;
    let (fa, fb) = (alice.fingerprint(), bob.fingerprint());

    // Both online: the largest image goes in one message, acknowledged.
    bob.refresh_listeners().await.unwrap();
    let big = png(pharos_wire::MAX_IMAGE_BYTES);
    let id = alice.send_image(&fb, "image/png", big.clone()).await.unwrap();
    let sent = alice.messages(&fb).into_iter().find(|m| m.id == id).unwrap();
    assert_eq!(sent.status, Status::Delivered);
    assert_eq!(sent.image.as_ref().unwrap().bytes as usize, big.len());
    let got = bob.messages(&fa).into_iter().find(|m| m.id == id).unwrap();
    assert_eq!((got.status, got.text.as_str()), (Status::Received, ""));
    assert_eq!(bob.image(&id).unwrap(), ("image/png".to_string(), big.clone()));
    assert_eq!(alice.image(&id).unwrap().1, big, "the sender keeps its copy");

    // Bob offline: it waits in his mailbox on Relay, whole, and arrives intact.
    bob.stop_listeners();
    // Hosting ends when the stopped task is dropped, a moment later; a dial
    // in between would reach a listener nobody reads.
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    let small = png(50_000);
    let id2 = alice.send_image(&fb, "image/png", small.clone()).await.unwrap();
    assert_eq!(status_of_id(&alice, &fb, &id2), Status::OnRelay);
    assert_eq!(bob.fetch_mailboxes().await.unwrap(), 1);
    assert_eq!(bob.image(&id2).unwrap().1, small);

    // What is not an allowed image never leaves.
    assert!(alice.send_image(&fb, "image/png", png(pharos_wire::MAX_IMAGE_BYTES + 1)).await.is_err());
    assert!(alice.send_image(&fb, "image/svg+xml", b"<svg onload=x>".to_vec()).await.is_err());
    assert!(alice.send_image(&fb, "image/jpeg", png(100)).await.is_err(), "a PNG called a JPEG");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_queued_image_survives_a_restart_and_removing_a_friend_drops_its_images() {
    let net = MemNet::default();
    let t = T::new();
    let blobs: Arc<dyn pharos_node::Blobs> = Arc::new(pharos_node::MemBlobs::default());
    let (alice, _rx) = Node::with_blobs(State::new("Alice"), net.clone(), t.clock(), blobs.clone());
    let bob = node(&net, &t, "Bob");
    pair_by_text(&alice, &bob).await;
    let fb = bob.fingerprint();
    // Bob is offline and has no Relay: it waits in Alice's outbox.
    let id = alice.send_image(&fb, "image/png", png(10_000)).await.unwrap();
    assert_eq!(status_of_id(&alice, &fb, &id), Status::Queued);
    // Alice restarts; her saved state and the image store are what she has.
    let saved = alice.snapshot();
    drop(alice);
    let (alice, _rx2) = Node::with_blobs(State::from_bytes(&saved).unwrap(), net.clone(), t.clock(), blobs.clone());
    bob.refresh_listeners().await.unwrap();
    alice.deliver_all().await;
    assert_eq!(status_of_id(&alice, &fb, &id), Status::Delivered);
    assert_eq!(bob.image(&id).unwrap().1, png(10_000));
    alice.remove_friend(&fb);
    assert!(blobs.get(&id).is_none(), "a removed friend's images are gone too");
}

fn status_of_id(n: &Node<MemNet>, friend: &[u8; 16], id: &[u8; 16]) -> Status {
    n.messages(friend).into_iter().find(|m| &m.id == id).unwrap().status
}

#[tokio::test(flavor = "multi_thread")]
async fn directory_follows_a_move() {
    let net = MemNet::default();
    let t = T::new();
    relay(&net, "old.onion").await;
    relay(&net, "new.onion").await;
    let (alice, bob) = (node(&net, &t, "Alice"), node(&net, &t, "Bob"));
    bob.set_relay(Some("old.onion".into())).await.unwrap();
    pair_by_text_or_drop(&bob, &alice).await;
    let fb = bob.fingerprint();
    assert_eq!(alice.friends()[0].relay.as_deref(), Some("old.onion"));
    bob.set_relay(Some("new.onion".into())).await.unwrap();
    assert_eq!(alice.lookup(&fb).await.unwrap().as_deref(), Some("new.onion"));
    assert_eq!(alice.friends()[0].relay.as_deref(), Some("new.onion"));
    // Messages now go to the new mailbox.
    alice.send(&fb, "found you").await.unwrap();
    assert_eq!(bob.fetch_mailboxes().await.unwrap(), 1);
}

async fn pair_by_text_or_drop(owner: &Node<MemNet>, scanner: &Node<MemNet>) {
    let s = scanner.scan_card(&owner.my_card().unwrap()).await.unwrap();
    match s.reply {
        Some(r) => {
            owner.accept_reply(&r).unwrap();
        }
        None => {
            owner.poll_pairings().await.unwrap();
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn state_survives_a_restart() {
    let net = MemNet::default();
    let t = T::new();
    let (alice, bob) = (node(&net, &t, "Alice"), node(&net, &t, "Bob"));
    pair_by_text(&alice, &bob).await;
    bob.refresh_listeners().await.unwrap();
    alice.send(&bob.fingerprint(), "before").await.unwrap();
    // Alice restarts from her saved state.
    let saved = alice.snapshot();
    drop(alice);
    let (alice, _rx) = Node::new(State::from_bytes(&saved).unwrap(), net.clone(), t.clock());
    alice.send(&bob.fingerprint(), "after").await.unwrap();
    assert_eq!(status_of(&alice, &bob.fingerprint(), "after"), Status::Delivered);
    assert_eq!(bob.messages(&alice.fingerprint()).len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn hostile_input_is_refused() {
    let net = MemNet::default();
    let t = T::new();
    let (alice, bob, eve) = (node(&net, &t, "Alice"), node(&net, &t, "Bob"), node(&net, &t, "Eve"));
    pair_by_text(&alice, &bob).await;
    bob.refresh_listeners().await.unwrap();
    // A reply meant for Alice does not work for Eve, and a reply to a card
    // Alice never showed does nothing.
    let s = eve.scan_card(&alice.my_card().unwrap()).await.unwrap();
    assert!(bob.accept_reply(s.reply.as_ref().unwrap()).is_err());
    assert!(alice.accept_reply("pharos-reply:AAAA").is_err());
    // Own card, duplicate friend, a stale card.
    assert!(alice.scan_card(&alice.my_card().unwrap()).await.is_err());
    assert!(bob.scan_card(&alice.my_card().unwrap()).await.is_err());
    let card = alice.my_card().unwrap();
    let late = T::new();
    late.add(pharos_id::CARD_TTL_SECS + 10);
    let carol = node(&net, &late, "Carol");
    assert!(carol.scan_card(&card).await.is_err());
    // Too long, empty.
    assert!(alice.send(&bob.fingerprint(), &"x".repeat(1001)).await.is_err());
    assert!(alice.send(&bob.fingerprint(), "   ").await.is_err());
    // Garbage and an oversized frame on Bob's rendezvous onion: the connection
    // is dropped, Bob keeps working.
    let candidates = {
        // Dial what Alice would dial, but speak nonsense.
        let mut io = None;
        for o in alice_candidates(&alice, &bob) {
            if let Ok(s) = net.dial(&o).await {
                io = Some(s);
                break;
            }
        }
        io.expect("bob is listening")
    };
    let mut io = candidates;
    io.write_all(&[0, 0, 0, 5, 1, 2, 3, 4, 5]).await.unwrap();
    drop(io);
    let mut io = net.dial(&alice_candidates(&alice, &bob)[0]).await.unwrap();
    io.write_all(&u32::MAX.to_be_bytes()).await.unwrap();
    drop(io);
    alice.send(&bob.fingerprint(), "still fine").await.unwrap();
    assert_eq!(status_of(&alice, &bob.fingerprint(), "still fine"), Status::Delivered);
}

fn alice_candidates(_alice: &Node<MemNet>, bob: &Node<MemNet>) -> Vec<String> {
    bob.debug_rendezvous_onions()
}

#[tokio::test(flavor = "multi_thread")]
async fn events_report_messages_and_statuses() {
    let net = MemNet::default();
    let t = T::new();
    let (alice, mut arx) = Node::new(State::new("Alice"), net.clone(), t.clock());
    let bob = node(&net, &t, "Bob");
    let card = alice.my_card().unwrap();
    let r = bob.scan_card(&card).await.unwrap().reply.unwrap();
    alice.accept_reply(&r).unwrap();
    bob.refresh_listeners().await.unwrap();
    alice.send(&bob.fingerprint(), "evt").await.unwrap();
    let mut seen = vec![];
    while let Ok(e) = arx.try_recv() {
        seen.push(e);
    }
    assert!(seen.iter().any(|e| matches!(e, Event::FriendAdded { name, .. } if name == "Bob")));
    assert!(seen.iter().any(|e| matches!(e, Event::Message(m) if m.text == "evt")));
    assert!(seen.iter().any(|e| matches!(e, Event::Status { status: Status::Delivered, .. })));
}
