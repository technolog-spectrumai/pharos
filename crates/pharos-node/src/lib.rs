//! Enigma' engine, without the window (Stage 4). Everything a Pharos client
//! does, over any [`Net`]: arti in the app, an in-process network in tests.
//!
//! - **Pairing (D1)**: a card with a post-quantum key package is too long for
//!   a QR code, so the QR is a short [`Node::my_pair_code`]: it names this
//!   device and a secret, from which both sides derive an onion we host for
//!   pairing. The friend [`Node::scan`]s it, dials that onion, is given a
//!   fresh signed card, and answers on the same connection. As text, with
//!   nobody online at once: [`Node::my_card`] is the whole card; the friend's
//!   [`Node::scan_card`] gives a reply — left on our Relay if the card names
//!   one, otherwise shown for us to [`Node::accept_reply`];
//!   [`Node::poll_pairings`] picks replies up from Relay.
//! - **Direct (D2)**: per friend we host this week's rendezvous onion
//!   ([`Node::refresh_listeners`]) and dial theirs ([`Node::deliver`]). Each
//!   message is one frame (MLS ciphertext of a padded envelope); the receiver
//!   answers each with a sealed acknowledgement.
//! - **Offline (4.4)**: without Relay a message waits in the outbox until a
//!   direct delivery works. With the friend's Relay it is left in their
//!   mailbox ([`Status::OnRelay`]); they fetch it ([`Node::fetch_mailboxes`])
//!   and acknowledge, then it is [`Status::Delivered`].
//! - **Directory (D5)**: [`Node::publish_directory`] files a sealed "my
//!   Relay is now X" record on the Relay addresses friends know;
//!   [`Node::lookup`] follows it.
//!
//! - **Key changes**: twice a week each friendship's MLS group moves to a new
//!   epoch, the two taking turns ([`Node::rotate_due`]), so that each side's
//!   own key is replaced weekly and whoever read a device once is locked out
//!   again. The change is prepared, sent as a message, and taken into use
//!   only when the friend is seen to have it.
//!
//! State is one serialisable [`State`]; the app saves [`Node::snapshot`] in its
//! vault whenever an [`Event::Changed`] arrives.

pub mod net;
pub mod relay;

use anyhow::{anyhow, bail, Result};
use net::{BoxIo, Listener, Net};
use pharos_id::{ContactCard, DeviceKey, PairCode, PairReply};
use pharos_rendezvous::{week_of, Fingerprint, FriendshipSecret};
use pharos_seal::{open_labelled, seal_labelled, Friendship, Opened};
use pharos_wire::{read_frame, write_frame, Body, Envelope, MsgId};
use rand_core::{OsRng, RngCore};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;

const MLS_GROUP: &str = "pharos";
const DIRECTORY_LABEL: &[u8] = b"pharos/directory/v1";
const ACK_TIMEOUT: Duration = Duration::from_secs(45);
const IDLE_TIMEOUT: Duration = Duration::from_secs(120);
/// Messages kept per friend (oldest dropped first).
pub const HISTORY_CAP: usize = 500;
/// A shown card that nobody answered is forgotten after this.
const PENDING_TTL: u64 = pharos_id::CARD_TTL_SECS;
/// A pairing code nobody used stops working after this (its onion is dropped).
pub const PAIR_CODE_TTL: u64 = 24 * 3600;
/// The first frame on a pairing onion: "give me your card".
const PAIR_HELLO: &[u8] = b"pharos/pair/2";
/// How long the code's owner waits for the scanner's reply to its card.
const PAIR_REPLY_TIMEOUT: Duration = Duration::from_secs(120);
/// Pairing connections served at once; a code's holder cannot open more.
const PAIR_CONNS: usize = 4;
/// How long a scanner keeps dialling a pairing onion: a newly hosted onion
/// takes a while to become reachable over Tor.
const PAIR_PATIENCE_SECS: u64 = 120;
const PAIR_RETRY: Duration = Duration::from_secs(5);
/// How often a friendship's keys change. The two take turns, so each side's
/// own key is replaced once a week.
pub const ROTATE_SECS: u64 = pharos_rendezvous::WEEK_SECS / 2;
/// What a friend from before the post-quantum suite answers to everything.
const STALE: &str = "pair again with this friend: the friendship was made by an older Enigma, before post-quantum encryption";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Status {
    /// Waiting for a direct delivery (or for the friend's Relay to answer).
    Queued,
    /// Left in the friend's Relay mailbox; not yet acknowledged.
    OnRelay,
    /// The friend has it.
    Delivered,
    /// From the friend.
    Received,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    pub id: MsgId,
    pub friend: Fingerprint,
    /// Empty for an image.
    pub text: String,
    pub sent_ms: u64,
    pub status: Status,
    /// An image's type and size; its bytes are in the [`Blobs`] store, under the message id.
    pub image: Option<ImageMeta>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageMeta {
    pub mime: String,
    pub bytes: u32,
}

/// Where image bytes live, apart from the state (which is saved whole on every
/// change and must stay small). The app keeps them in its vault; tests and the
/// demo in memory.
pub trait Blobs: Send + Sync {
    fn put(&self, id: &MsgId, data: &[u8]);
    fn get(&self, id: &MsgId) -> Option<Vec<u8>>;
    fn remove(&self, id: &MsgId);
}

#[derive(Default)]
pub struct MemBlobs(Mutex<HashMap<MsgId, Vec<u8>>>);

impl Blobs for MemBlobs {
    fn put(&self, id: &MsgId, data: &[u8]) {
        self.0.lock().unwrap().insert(*id, data.to_vec());
    }
    fn get(&self, id: &MsgId) -> Option<Vec<u8>> {
        self.0.lock().unwrap().get(id).cloned()
    }
    fn remove(&self, id: &MsgId) {
        self.0.lock().unwrap().remove(id);
    }
}

/// The saved state of formats 1 and 2 (before the post-quantum suite): the
/// friends and what was said are kept; their MLS groups are of the old suite
/// and cannot be opened, so each friend is marked to be paired again.
mod v2 {
    use super::*;
    #[derive(Serialize, Deserialize)]
    pub struct Friend {
        pub fp: Fingerprint,
        pub name: String,
        pub device: [u8; 32],
        pub secret: [u8; 32],
        pub mls: Vec<u8>,
        pub relay: Option<String>,
        pub added_secs: u64,
        pub last_seen_secs: Option<u64>,
        pub cursor: i64,
        pub acks: Vec<MsgId>,
    }
    #[derive(Serialize, Deserialize)]
    pub struct State {
        pub device: [u8; 32],
        pub name: String,
        pub relay: Option<String>,
        pub previous_relay: Vec<String>,
        pub friends: Vec<Friend>,
        pub messages: Vec<Message>,
        pub pending: Vec<Pending>,
    }
    impl State {
        pub fn upgrade(self) -> super::State {
            v3::State {
                device: self.device,
                name: self.name,
                relay: self.relay,
                previous_relay: self.previous_relay,
                friends: self
                    .friends
                    .into_iter()
                    .map(|f| v3::Friend {
                        fp: f.fp,
                        name: f.name,
                        device: f.device,
                        secret: f.secret,
                        mls: vec![],
                        relay: f.relay,
                        added_secs: f.added_secs,
                        last_seen_secs: f.last_seen_secs,
                        cursor: 0,
                        acks: vec![],
                        stale: true,
                    })
                    .collect(),
                messages: self.messages,
                // Cards shown before the upgrade carry old key packages.
                pending: vec![],
                pairing: None,
            }
            .upgrade()
        }
    }
}

/// Format 3 (post-quantum, before key changes): the same, and each friendship's
/// keys are due to change from when it was made.
mod v3 {
    use super::*;
    #[derive(Serialize, Deserialize)]
    pub struct Friend {
        pub fp: Fingerprint,
        pub name: String,
        pub device: [u8; 32],
        pub secret: [u8; 32],
        pub mls: Vec<u8>,
        pub relay: Option<String>,
        pub added_secs: u64,
        pub last_seen_secs: Option<u64>,
        pub cursor: i64,
        pub acks: Vec<MsgId>,
        pub stale: bool,
    }
    #[derive(Serialize, Deserialize)]
    pub struct State {
        pub device: [u8; 32],
        pub name: String,
        pub relay: Option<String>,
        pub previous_relay: Vec<String>,
        pub friends: Vec<Friend>,
        pub messages: Vec<Message>,
        pub pending: Vec<Pending>,
        pub pairing: Option<PairingSeed>,
    }
    impl State {
        pub fn upgrade(self) -> super::State {
            super::State {
                device: self.device,
                name: self.name,
                relay: self.relay,
                previous_relay: self.previous_relay,
                friends: self
                    .friends
                    .into_iter()
                    .map(|f| super::Friend {
                        fp: f.fp,
                        name: f.name,
                        device: f.device,
                        secret: f.secret,
                        mls: f.mls,
                        relay: f.relay,
                        added_secs: f.added_secs,
                        last_seen_secs: f.last_seen_secs,
                        cursor: f.cursor,
                        acks: f.acks,
                        stale: f.stale,
                        rotated_secs: f.added_secs,
                        next: None,
                    })
                    .collect(),
                messages: self.messages,
                pending: self.pending,
                pairing: self.pairing,
            }
        }
    }
}

/// The saved state before images (format 1, no marker): read and moved on.
mod v1 {
    use super::*;
    use v2::Friend;
    #[derive(Serialize, Deserialize)]
    pub struct Message {
        pub id: MsgId,
        pub friend: Fingerprint,
        pub text: String,
        pub sent_ms: u64,
        pub status: Status,
    }
    #[derive(Serialize, Deserialize)]
    pub struct State {
        pub device: [u8; 32],
        pub name: String,
        pub relay: Option<String>,
        pub previous_relay: Vec<String>,
        pub friends: Vec<Friend>,
        pub messages: Vec<Message>,
        pub pending: Vec<Pending>,
    }
}

/// Marks the saved state's format; format 1 had none.
const STATE_V2: &[u8; 4] = b"PHS2";
const STATE_V3: &[u8; 4] = b"PHS3";
const STATE_V4: &[u8; 4] = b"PHS4";

#[derive(Clone, Serialize, Deserialize)]
pub struct Friend {
    pub fp: Fingerprint,
    pub name: String,
    pub device: [u8; 32],
    secret: [u8; 32],
    mls: Vec<u8>,
    /// Where their mailbox is (from their card or their directory record).
    pub relay: Option<String>,
    pub added_secs: u64,
    pub last_seen_secs: Option<u64>,
    /// How far into our mailbox for them we have read.
    cursor: i64,
    /// Acknowledgements we owe them.
    acks: Vec<MsgId>,
    /// From before the post-quantum suite: kept with its history, but nothing
    /// is sent or opened until the two pair again.
    stale: bool,
    /// When the friendship's keys last changed (or it was made).
    rotated_secs: u64,
    /// A key change of ours the friend is not yet seen to have.
    next: Option<Rotation>,
}

/// A prepared key change: we go on in the current epoch until something from
/// the friend opens in the new one.
#[derive(Clone, Serialize, Deserialize)]
struct Rotation {
    /// The id of the message that carries the commit.
    id: MsgId,
    commit: Vec<u8>,
    /// The friendship's MLS state with the commit merged.
    mls: Vec<u8>,
    /// Left in the friend's Relay mailbox already (once is enough there).
    on_relay: bool,
}

/// Whose turn a key change is in `epoch`: the two alternate, the lower
/// fingerprint in odd epochs (a friendship starts in epoch 1), so no two
/// changes are ever made at once.
fn my_turn(me: &Fingerprint, friend: &Fingerprint, epoch: u64) -> bool {
    (me < friend) == (epoch % 2 == 1)
}

impl Friend {
    fn secret(&self) -> FriendshipSecret {
        FriendshipSecret::from_bytes(self.secret)
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Pending {
    token: [u8; 16],
    mls: Vec<u8>,
    created_secs: u64,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct State {
    device: [u8; 32],
    pub name: String,
    /// Our own Relay (optional): our mailbox and pairing drop-off.
    pub relay: Option<String>,
    /// Relay addresses we used before; our directory record is left there too.
    previous_relay: Vec<String>,
    friends: Vec<Friend>,
    messages: Vec<Message>,
    pending: Vec<Pending>,
    /// The pairing code in use, if one was shown and not yet used or expired.
    pairing: Option<PairingSeed>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct PairingSeed {
    secret: [u8; 16],
    created_secs: u64,
}

impl State {
    pub fn new(name: &str) -> Self {
        State {
            device: DeviceKey::generate().to_bytes(),
            name: name.to_string(),
            relay: None,
            previous_relay: vec![],
            friends: vec![],
            messages: vec![],
            pending: vec![],
            pairing: None,
        }
    }
    pub fn from_bytes(b: &[u8]) -> Result<Self> {
        if let Some(rest) = b.strip_prefix(STATE_V4.as_slice()) {
            return Ok(postcard::from_bytes(rest)?);
        }
        if let Some(rest) = b.strip_prefix(STATE_V3.as_slice()) {
            return Ok(postcard::from_bytes::<v3::State>(rest)?.upgrade());
        }
        if let Some(rest) = b.strip_prefix(STATE_V2.as_slice()) {
            return Ok(postcard::from_bytes::<v2::State>(rest)?.upgrade());
        }
        // Format 1: the same, without images.
        let o: v1::State = postcard::from_bytes(b)?;
        Ok(v2::State {
            device: o.device,
            name: o.name,
            relay: o.relay,
            previous_relay: o.previous_relay,
            friends: o.friends,
            messages: o
                .messages
                .into_iter()
                .map(|m| Message { id: m.id, friend: m.friend, text: m.text, sent_ms: m.sent_ms, status: m.status, image: None })
                .collect(),
            pending: o.pending,
        }
        .upgrade())
    }
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = STATE_V4.to_vec();
        out.extend(postcard::to_stdvec(self).expect("state encodes"));
        out
    }
    fn key(&self) -> DeviceKey {
        DeviceKey::from_bytes(&self.device)
    }
    fn me(&self) -> Fingerprint {
        self.key().fingerprint()
    }
    fn friend_mut(&mut self, fp: &Fingerprint) -> Result<&mut Friend> {
        self.friends.iter_mut().find(|f| &f.fp == fp).ok_or_else(|| anyhow!("no such friend"))
    }
    /// A friend we can write to: there, and not waiting to be paired again.
    fn live_friend_mut(&mut self, fp: &Fingerprint) -> Result<&mut Friend> {
        let f = self.friend_mut(fp)?;
        if f.stale {
            bail!(STALE);
        }
        Ok(f)
    }
    /// Refuse a pairing with ourselves or with a friend we already have. A
    /// friend waiting to be paired again is what pairing is for.
    fn check_new(&self, fp: &Fingerprint, name: &str) -> Result<()> {
        if fp == &self.me() {
            bail!("this is your own card");
        }
        if self.friends.iter().any(|f| &f.fp == fp && !f.stale) {
            bail!("{name} is already a friend");
        }
        Ok(())
    }
    /// Add a friend, in place of the entry waiting to be paired again if there
    /// is one (what was said stays: messages are kept by fingerprint).
    fn put_friend(&mut self, f: Friend) {
        match self.friends.iter_mut().find(|x| x.fp == f.fp) {
            Some(old) => *old = Friend { added_secs: old.added_secs, ..f },
            None => self.friends.push(f),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// Something to save.
    Changed,
    Message(Message),
    Status { id: MsgId, status: Status },
    FriendAdded { fp: Fingerprint, name: String },
    FriendMoved { fp: Fingerprint, relay: String },
}

/// What scanning a friend's card did.
#[derive(Debug)]
pub struct Scanned {
    pub friend: Fingerprint,
    pub name: String,
    /// Show this to the friend if it could not be left on their Relay.
    pub reply: Option<String>,
}

/// A friend as the window shows it.
#[derive(Debug, Clone, Serialize)]
pub struct FriendView {
    pub id: String,
    pub name: String,
    pub fingerprint: String,
    pub relay: Option<String>,
    pub last_seen_secs: Option<u64>,
    /// From before the post-quantum suite: pair again to write to them.
    pub needs_pairing: bool,
}

pub struct Node<N: Net> {
    inner: Arc<Inner<N>>,
}

impl<N: Net> Clone for Node<N> {
    fn clone(&self) -> Self {
        Node { inner: self.inner.clone() }
    }
}

struct Inner<N> {
    net: N,
    blobs: Arc<dyn Blobs>,
    st: Mutex<State>,
    events: mpsc::UnboundedSender<Event>,
    clock: Clock,
    hosts: Mutex<HashMap<Fingerprint, Hosted>>,
    /// The pairing onion we host, by its code's secret.
    pairing: Mutex<Option<([u8; 16], AbortOnDrop)>>,
    pair_conns: Arc<tokio::sync::Semaphore>,
    /// One [`Node::refresh_pairing`] at a time: two hosting the same onion
    /// would each take the other's down.
    pair_refresh: tokio::sync::Mutex<()>,
    pair_patience_secs: AtomicU64,
}

struct Hosted {
    week: u64,
    _task: AbortOnDrop,
}

struct AbortOnDrop(tokio::task::JoinHandle<()>);
impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Seconds since the Unix epoch (injected so tests can move time).
pub type Clock = Arc<dyn Fn() -> u64 + Send + Sync>;

pub fn system_clock() -> Clock {
    Arc::new(system_secs)
}

pub fn system_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn random<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    OsRng.fill_bytes(&mut b);
    b
}

pub fn hex(b: &[u8]) -> String {
    data_encoding::HEXLOWER.encode(b)
}

/// A Relay to use, from what the person scanned or typed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayTarget {
    pub onion: String,
    /// The name its code carries; a bare address has none.
    pub name: Option<String>,
    /// From an owner's code (`relay owner`): the right to read its status.
    pub owner: Option<OwnerKey>,
}

/// The owner's right to read one Relay's status. Enigma keeps it in the
/// vault beside the state ([`OwnerKey::to_bytes`]), not in it.
#[derive(Clone, PartialEq, Eq)]
pub struct OwnerKey {
    pub onion: String,
    pub token: [u8; 32],
}

impl std::fmt::Debug for OwnerKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "OwnerKey({}, token …)", self.onion)
    }
}

impl OwnerKey {
    pub fn to_bytes(&self) -> Vec<u8> {
        format!("{}\n{}", self.onion, hex(&self.token)).into_bytes()
    }

    pub fn from_bytes(b: &[u8]) -> Option<Self> {
        let (onion, token) = std::str::from_utf8(b).ok()?.split_once('\n')?;
        let token = data_encoding::HEXLOWER.decode(token.as_bytes()).ok()?.try_into().ok()?;
        Some(OwnerKey { onion: onion.to_string(), token })
    }
}

/// Read a Relay from a code (`pharos-relay:…`, from its page or `relay
/// code`), an owner's code (`pharos-owner:…`, from `relay owner`) or a bare
/// v3 `.onion` address, checksum checked. Empty means none.
pub fn parse_relay(text: &str) -> Result<Option<RelayTarget>> {
    let t = text.trim();
    if t.is_empty() {
        return Ok(None);
    }
    let prefix = pharos_id::RELAY_PREFIX;
    if t.get(..prefix.len()).is_some_and(|p| p.eq_ignore_ascii_case(prefix)) {
        let c = pharos_id::RelayCode::from_text(t).map_err(|e| anyhow!("that Relay code does not read: {e}"))?;
        return Ok(Some(RelayTarget { onion: c.onion_address(), name: Some(c.name), owner: None }));
    }
    if pharos_id::is_owner_code(t) {
        let c = pharos_id::OwnerCode::from_text(t).map_err(|e| anyhow!("that owner's code does not read: {e}"))?;
        let onion = c.onion_address();
        return Ok(Some(RelayTarget { owner: Some(OwnerKey { onion: onion.clone(), token: c.token }), onion, name: Some(c.name) }));
    }
    let pk = pharos_rendezvous::parse_onion(t)
        .ok_or_else(|| anyhow!("not a Relay code or a .onion address (a typo fails the address's checksum)"))?;
    Ok(Some(RelayTarget { onion: pharos_rendezvous::onion_address(&pk), name: None, owner: None }))
}

pub fn parse_fp(s: &str) -> Result<Fingerprint> {
    let v = data_encoding::HEXLOWER_PERMISSIVE.decode(s.as_bytes())?;
    v.try_into().map_err(|_| anyhow!("not a friend id"))
}

#[derive(Serialize, Deserialize)]
struct DirectoryRecord {
    relay: Option<String>,
    at: u64,
}

impl<N: Net> Node<N> {
    /// A node keeping image bytes in memory (tests, the demo).
    pub fn new(state: State, net: N, clock: Clock) -> (Self, mpsc::UnboundedReceiver<Event>) {
        Self::with_blobs(state, net, clock, Arc::new(MemBlobs::default()))
    }

    pub fn with_blobs(state: State, net: N, clock: Clock, blobs: Arc<dyn Blobs>) -> (Self, mpsc::UnboundedReceiver<Event>) {
        let (tx, rx) = mpsc::unbounded_channel();
        let inner = Inner {
            net,
            blobs,
            st: Mutex::new(state),
            events: tx,
            clock,
            hosts: Mutex::default(),
            pairing: Mutex::default(),
            pair_conns: Arc::new(tokio::sync::Semaphore::new(PAIR_CONNS)),
            pair_refresh: tokio::sync::Mutex::new(()),
            pair_patience_secs: AtomicU64::new(PAIR_PATIENCE_SECS),
        };
        (Node { inner: Arc::new(inner) }, rx)
    }

    fn st(&self) -> std::sync::MutexGuard<'_, State> {
        self.inner.st.lock().unwrap_or_else(|p| p.into_inner())
    }
    fn now(&self) -> u64 {
        (self.inner.clock)()
    }
    fn emit(&self, e: Event) {
        let _ = self.inner.events.send(e);
    }
    fn changed(&self) {
        self.emit(Event::Changed);
    }

    pub fn snapshot(&self) -> Vec<u8> {
        self.st().to_bytes()
    }
    pub fn fingerprint(&self) -> Fingerprint {
        self.st().me()
    }
    pub fn fingerprint_words(&self) -> String {
        pharos_id::fingerprint_words(&self.fingerprint())
    }
    pub fn name(&self) -> String {
        self.st().name.clone()
    }
    pub fn relay(&self) -> Option<String> {
        self.st().relay.clone()
    }

    pub fn set_name(&self, name: &str) -> Result<()> {
        let n = name.trim();
        if n.is_empty() || n.chars().count() > 64 {
            bail!("a name is 1 to 64 characters");
        }
        self.st().name = n.to_string();
        self.changed();
        Ok(())
    }

    pub fn friends(&self) -> Vec<FriendView> {
        self.st()
            .friends
            .iter()
            .map(|f| FriendView {
                id: hex(&f.fp),
                name: f.name.clone(),
                fingerprint: pharos_id::fingerprint_words(&f.fp),
                relay: f.relay.clone(),
                last_seen_secs: f.last_seen_secs,
                needs_pairing: f.stale,
            })
            .collect()
    }

    pub fn messages(&self, friend: &Fingerprint) -> Vec<Message> {
        self.st().messages.iter().filter(|m| &m.friend == friend).cloned().collect()
    }

    pub fn remove_friend(&self, friend: &Fingerprint) {
        {
            let mut st = self.st();
            st.friends.retain(|f| &f.fp != friend);
            for m in st.messages.iter().filter(|m| &m.friend == friend && m.image.is_some()) {
                self.inner.blobs.remove(&m.id);
            }
            st.messages.retain(|m| &m.friend != friend);
        }
        self.inner.hosts.lock().unwrap().remove(friend);
        self.changed();
    }

    /// Use `onion` as our Relay (checked first), or none.
    pub async fn set_relay(&self, onion: Option<String>) -> Result<()> {
        if let Some(o) = &onion {
            relay::health(&self.inner.net, o).await?;
        }
        {
            let mut st = self.st();
            if let Some(old) = st.relay.take() {
                if Some(&old) != onion.as_ref() && !st.previous_relay.contains(&old) {
                    st.previous_relay.push(old);
                }
            }
            st.relay = onion;
        }
        self.changed();
        let _ = self.publish_directory().await;
        Ok(())
    }

    /// How full our Relay is, asked with its owner's key. Refused when the
    /// key is for another Relay than the one in use.
    pub async fn relay_status(&self, owner: &OwnerKey) -> Result<relay::Status> {
        match self.relay() {
            Some(o) if o == owner.onion => relay::status(&self.inner.net, &o, &owner.token).await,
            _ => bail!("the owner's code is for another Relay than the one in use"),
        }
    }

    // ── pairing (D1) ──────────────────────────────────────────────────────────

    /// A fresh card, whole, as text: for a friend who is not here (it is far
    /// too long for a QR code; that is [`Node::my_pair_code`]). Each card
    /// carries its own MLS key package and one-time token; an unanswered card
    /// is forgotten after a week.
    pub fn my_card(&self) -> Result<String> {
        Ok(self.fresh_card()?.to_text())
    }

    fn fresh_card(&self) -> Result<ContactCard> {
        let now = self.now();
        let mut st = self.st();
        let key = st.key();
        let mut f = Friendship::new(MLS_GROUP, &key.mls_identity())?;
        let kp = f.key_package()?;
        let token = random::<16>();
        let card = ContactCard::new(&key, &st.name, kp, st.relay.clone(), token, now)?;
        st.pending.retain(|p| now.saturating_sub(p.created_secs) < PENDING_TTL);
        st.pending.push(Pending { token, mls: f.export_state()?, created_secs: now });
        drop(st);
        self.changed();
        Ok(card)
    }

    /// The code to show as a QR: short, and good until someone pairs with it
    /// or a day passes. It works while this Enigma runs: we start hosting
    /// its onion now, and a scanner keeps dialling while Tor announces it.
    pub async fn my_pair_code(&self) -> Result<String> {
        let now = self.now();
        let code = {
            let mut st = self.st();
            if st.pairing.as_ref().is_none_or(|p| now.saturating_sub(p.created_secs) >= PAIR_CODE_TTL) {
                st.pairing = Some(PairingSeed { secret: random(), created_secs: now });
            }
            PairCode::new(&st.key(), st.pairing.as_ref().unwrap().secret)
        };
        self.changed();
        // Not in the background: a hosting started late could outlive a lock.
        // If it fails now (Tor not up yet), the next round tries again.
        let _ = self.refresh_pairing().await;
        Ok(code.to_text())
    }

    /// Host the pairing onion of the code in use; drop it once the code has
    /// been used or has expired.
    pub async fn refresh_pairing(&self) -> Result<()> {
        let _one = self.inner.pair_refresh.lock().await;
        let now = self.now();
        let (seed, device) = {
            let mut st = self.st();
            if st.pairing.as_ref().is_some_and(|p| now.saturating_sub(p.created_secs) >= PAIR_CODE_TTL) {
                st.pairing = None;
            }
            (st.pairing.as_ref().map(|p| p.secret), st.key().public())
        };
        let Some(secret) = seed else {
            *self.inner.pairing.lock().unwrap() = None;
            return Ok(());
        };
        if self.inner.pairing.lock().unwrap().as_ref().is_some_and(|(s, _)| s == &secret) {
            return Ok(());
        }
        let key = pharos_rendezvous::pairing_onion(&secret, &device);
        let nick = format!("pair{}", &hex(&key.public_key())[..12]);
        let listener = self.inner.net.host(&nick, key.expanded_secret(), &key.onion_address()).await?;
        let task = tokio::spawn(self.clone().serve_pairing(listener));
        *self.inner.pairing.lock().unwrap() = Some((secret, AbortOnDrop(task)));
        Ok(())
    }

    /// The pairing onion this node hosts right now (tests and diagnostics).
    pub fn debug_pairing_onion(&self) -> Option<String> {
        let st = self.st();
        st.pairing.as_ref().map(|p| pharos_rendezvous::pairing_onion(&p.secret, &st.key().public()).onion_address())
    }

    /// How long [`Node::scan`] keeps dialling a pairing onion (tests shorten it).
    pub fn set_pairing_patience(&self, secs: u64) {
        self.inner.pair_patience_secs.store(secs, Ordering::Relaxed);
    }

    async fn serve_pairing(self, mut l: Listener) {
        let _guard = l.guard;
        while let Some(io) = l.incoming.recv().await {
            // Whoever holds the code may connect; no more than a few at once.
            let Ok(permit) = self.inner.pair_conns.clone().try_acquire_owned() else { continue };
            let me = self.clone();
            tokio::spawn(async move {
                let _permit = permit;
                let _ = me.pair_conn(io).await;
            });
        }
    }

    /// One scanner on the pairing onion: hello, our fresh card, its reply, our verdict.
    async fn pair_conn(&self, mut io: BoxIo) -> Result<()> {
        let hello = tokio::time::timeout(IDLE_TIMEOUT, read_frame(&mut io)).await??;
        if hello != PAIR_HELLO {
            bail!("not a pairing");
        }
        let card = self.fresh_card()?;
        let token = card.body.pairing_token;
        let done = async {
            write_frame(&mut io, &postcard::to_stdvec(&card)?).await?;
            let bytes = tokio::time::timeout(PAIR_REPLY_TIMEOUT, read_frame(&mut io)).await??;
            let reply = PairReply::from_bytes(&bytes, &self.fingerprint(), self.now())?;
            anyhow::Ok(self.accept(reply))
        }
        .await;
        let verdict = match done {
            Ok(v) => v,
            Err(e) => {
                // Nobody answered this card: forget it.
                self.st().pending.retain(|p| p.token != token);
                self.changed();
                return Err(e);
            }
        };
        match &verdict {
            Ok(_) => {
                // The code is spent: the next one names another onion.
                self.st().pairing = None;
                self.changed();
                write_frame(&mut io, &[1]).await?;
                let _ = tokio::io::AsyncWriteExt::shutdown(&mut io).await;
                *self.inner.pairing.lock().unwrap() = None;
            }
            Err(e) => {
                self.st().pending.retain(|p| p.token != token);
                let mut no = vec![0u8];
                no.extend(e.to_string().bytes().take(200));
                write_frame(&mut io, &no).await?;
            }
        }
        verdict.map(|_| ())
    }

    /// Scan or paste what a friend showed: a pairing code (the QR) or a whole card (text).
    pub async fn scan(&self, text: &str) -> Result<Scanned> {
        if pharos_id::is_pair_code(text) {
            self.scan_code(text).await
        } else {
            self.scan_card(text).await
        }
    }

    /// A pairing code: fetch the card from its owner's pairing onion, answer
    /// it there, and keep the friend once the owner has taken the answer.
    async fn scan_code(&self, text: &str) -> Result<Scanned> {
        let code = PairCode::from_text(text)?;
        self.st().check_new(&code.fingerprint(), "this")?;
        let onion = code.onion().onion_address();
        let patience = Duration::from_secs(self.inner.pair_patience_secs.load(Ordering::Relaxed));
        let started = tokio::time::Instant::now();
        let mut io = loop {
            match self.inner.net.dial(&onion).await {
                Ok(io) => break io,
                Err(_) if started.elapsed() + PAIR_RETRY < patience => tokio::time::sleep(PAIR_RETRY).await,
                Err(_) => bail!(
                    "your friend's Enigma does not answer: it must be open and connected, showing this code; a new code can take a minute or two to become reachable"
                ),
            }
        };
        write_frame(&mut io, PAIR_HELLO).await?;
        let bytes = tokio::time::timeout(ACK_TIMEOUT, read_frame(&mut io)).await.map_err(|_| anyhow!("no card came"))??;
        let card: ContactCard = postcard::from_bytes(&bytes).map_err(|e| anyhow!("malformed card: {e}"))?;
        card.verify(self.now())?;
        // The onion's key is no proof (the code derives it); the signature is.
        if card.body.device != code.device {
            bail!("the card that came is not signed by the device this code names");
        }
        let (friend, reply) = self.answer(&card)?;
        write_frame(&mut io, &reply.to_bytes()).await?;
        let verdict = tokio::time::timeout(PAIR_REPLY_TIMEOUT, read_frame(&mut io)).await.map_err(|_| anyhow!("your friend's Enigma did not confirm; scan the code again"))??;
        if verdict.first() != Some(&1) {
            bail!("your friend's Enigma refused: {}", String::from_utf8_lossy(verdict.get(1..).unwrap_or_default()));
        }
        Ok(self.keep(friend, None))
    }

    /// Our side of the friendship a card starts, and the reply to it. Nothing is kept yet.
    fn answer(&self, card: &ContactCard) -> Result<(Friend, PairReply)> {
        let now = self.now();
        let st = self.st();
        let fp = card.fingerprint();
        st.check_new(&fp, &card.body.name)?;
        let key = st.key();
        let mut f = Friendship::new(MLS_GROUP, &key.mls_identity())?;
        let welcome = f.start(&card.body.key_package)?;
        let friend = Friend {
            fp,
            name: card.body.name.clone(),
            device: card.body.device,
            secret: *f.friendship_secret()?.as_bytes(),
            mls: f.export_state()?,
            relay: card.body.relay.clone(),
            added_secs: now,
            last_seen_secs: None,
            cursor: 0,
            acks: vec![],
            stale: false,
            rotated_secs: now,
            next: None,
        };
        let mine = ContactCard::new(&key, &st.name, vec![], st.relay.clone(), [0; 16], now)?;
        Ok((friend, PairReply::new(&key, mine, card, welcome)))
    }

    fn keep(&self, friend: Friend, reply: Option<String>) -> Scanned {
        let (fp, name) = (friend.fp, friend.name.clone());
        self.st().put_friend(friend);
        self.inner.hosts.lock().unwrap().remove(&fp);
        self.changed();
        self.emit(Event::FriendAdded { fp, name: name.clone() });
        Scanned { friend: fp, name, reply }
    }

    /// A whole card (text): start the friendship and answer it. The reply is
    /// left on the card's Relay if it names one, otherwise returned to be
    /// sent back as text (it does not fit a QR code).
    pub async fn scan_card(&self, text: &str) -> Result<Scanned> {
        let card = ContactCard::from_text(text, self.now())?;
        let (friend, reply) = self.answer(&card)?;
        let mut scanned = self.keep(friend, Some(reply.to_text()));
        if let Some(p) = &card.body.relay {
            if relay::put_pairing(&self.inner.net, p, &card.body.pairing_token, reply.to_bytes()).await.is_ok() {
                scanned.reply = None;
            }
        }
        Ok(scanned)
    }

    /// Take a friend's reply to one of our cards (typed or scanned).
    pub fn accept_reply(&self, text: &str) -> Result<Fingerprint> {
        let me = self.fingerprint();
        let r = PairReply::from_text(text, &me, self.now())?;
        self.accept(r)
    }

    fn accept(&self, r: PairReply) -> Result<Fingerprint> {
        let now = self.now();
        let card = &r.body.card;
        let fp = card.fingerprint();
        let mut st = self.st();
        st.check_new(&fp, &card.body.name)?;
        // The welcome opens only for the key package it was made for.
        let mut found = None;
        for (i, p) in st.pending.iter().enumerate() {
            let mut f = Friendship::import_state(&p.mls)?;
            if f.join(&r.body.welcome).is_ok() {
                found = Some((i, f));
                break;
            }
        }
        let (i, f) = found.ok_or_else(|| anyhow!("this reply answers none of the cards you showed"))?;
        st.pending.remove(i);
        st.put_friend(Friend {
            fp,
            name: card.body.name.clone(),
            device: card.body.device,
            secret: *f.friendship_secret()?.as_bytes(),
            mls: f.export_state()?,
            relay: card.body.relay.clone(),
            added_secs: now,
            last_seen_secs: None,
            cursor: 0,
            acks: vec![],
            stale: false,
            rotated_secs: now,
            next: None,
        });
        let name = card.body.name.clone();
        drop(st);
        self.inner.hosts.lock().unwrap().remove(&fp);
        self.changed();
        self.emit(Event::FriendAdded { fp, name });
        Ok(fp)
    }

    /// Replies friends left on our Relay.
    pub async fn poll_pairings(&self) -> Result<Vec<Fingerprint>> {
        let (relay, tokens, me) = {
            let st = self.st();
            (st.relay.clone(), st.pending.iter().map(|p| p.token).collect::<Vec<_>>(), st.me())
        };
        let Some(p) = relay else { return Ok(vec![]) };
        let mut added = vec![];
        for t in tokens {
            if let Some(bytes) = relay::take_pairing(&self.inner.net, &p, &t).await? {
                let r = PairReply::from_bytes(&bytes, &me, self.now())?;
                added.push(self.accept(r)?);
            }
        }
        Ok(added)
    }

    // ── messages ──────────────────────────────────────────────────────────────

    /// Queue a message and try to deliver it now.
    pub async fn send(&self, friend: &Fingerprint, text: &str) -> Result<MsgId> {
        let id = self.queue(friend, text)?;
        let _ = self.deliver(friend).await;
        Ok(id)
    }

    /// Queue without delivering (the app delivers in the background).
    pub fn queue(&self, friend: &Fingerprint, text: &str) -> Result<MsgId> {
        let id = random::<16>();
        let env = Envelope::text(id, self.now() * 1000, text)?;
        let Body::Text(t) = env.body else { unreachable!() };
        let msg = Message { id, friend: *friend, text: t, sent_ms: env.sent_ms, status: Status::Queued, image: None };
        {
            let mut st = self.st();
            st.live_friend_mut(friend)?;
            push_capped(&mut st.messages, msg.clone(), &*self.inner.blobs);
        }
        self.changed();
        self.emit(Event::Message(msg));
        Ok(id)
    }

    /// Queue a small image (WebP, JPEG or PNG, at most `MAX_IMAGE_BYTES`), sent
    /// whole like a text. The window shrinks a picture to fit first.
    pub fn queue_image(&self, friend: &Fingerprint, mime: &str, data: Vec<u8>) -> Result<MsgId> {
        let id = random::<16>();
        let env = Envelope::image(id, self.now() * 1000, mime, data)?;
        let Body::Image { mime, data } = env.body else { unreachable!() };
        let msg = Message {
            id,
            friend: *friend,
            text: String::new(),
            sent_ms: env.sent_ms,
            status: Status::Queued,
            image: Some(ImageMeta { mime, bytes: data.len() as u32 }),
        };
        {
            let mut st = self.st();
            st.live_friend_mut(friend)?;
            self.inner.blobs.put(&id, &data);
            push_capped(&mut st.messages, msg.clone(), &*self.inner.blobs);
        }
        self.changed();
        self.emit(Event::Message(msg));
        Ok(id)
    }

    /// Queue and try to deliver now.
    pub async fn send_image(&self, friend: &Fingerprint, mime: &str, data: Vec<u8>) -> Result<MsgId> {
        let id = self.queue_image(friend, mime, data)?;
        let _ = self.deliver(friend).await;
        Ok(id)
    }

    /// An image message's type and bytes.
    pub fn image(&self, id: &MsgId) -> Option<(String, Vec<u8>)> {
        let mime = self.st().messages.iter().find(|m| &m.id == id)?.image.as_ref()?.mime.clone();
        Some((mime, self.inner.blobs.get(id)?))
    }

    /// The envelope that carries a queued message.
    fn envelope_of(&self, m: &Message) -> Result<Envelope> {
        match &m.image {
            None => Ok(Envelope::text(m.id, m.sent_ms, &m.text)?),
            Some(img) => {
                let data = self.inner.blobs.get(&m.id).ok_or_else(|| anyhow!("the image's bytes are gone"))?;
                Ok(Envelope::image(m.id, m.sent_ms, &img.mime, data)?)
            }
        }
    }

    fn set_status(&self, id: &MsgId, status: Status) {
        let mut hit = false;
        {
            let mut st = self.st();
            if let Some(m) = st.messages.iter_mut().find(|m| &m.id == id && m.status != Status::Received) {
                if m.status != status && m.status != Status::Delivered {
                    m.status = status;
                    hit = true;
                }
            }
        }
        if hit {
            self.changed();
            self.emit(Event::Status { id: *id, status });
        }
    }

    /// Seal one envelope for `friend`, saving the advanced MLS state.
    fn seal(&self, friend: &Fingerprint, env: &Envelope) -> Result<Vec<u8>> {
        let mut st = self.st();
        let fr = st.live_friend_mut(friend)?;
        let mut f = Friendship::import_state(&fr.mls)?;
        let ct = f.seal(env)?;
        fr.mls = f.export_state()?;
        Ok(ct)
    }

    fn open(&self, friend: &Fingerprint, ct: &[u8]) -> Result<Opened> {
        let mut st = self.st();
        let now = (self.inner.clock)();
        let fr = st.live_friend_mut(friend)?;
        let mut f = Friendship::import_state(&fr.mls)?;
        let o = match f.open(ct) {
            Ok(o) => o,
            Err(e) => {
                // It may be sealed in the epoch of a key change we prepared:
                // then the friend has the change, and we take it into use.
                let Some(next) = &fr.next else { return Err(e.into()) };
                f = Friendship::import_state(&next.mls)?;
                let o = f.open(ct).map_err(|_| e)?;
                fr.next = None;
                fr.rotated_secs = now;
                o
            }
        };
        fr.mls = f.export_state()?;
        fr.last_seen_secs = Some(now);
        Ok(o)
    }

    // ── key changes ───────────────────────────────────────────────────────────

    /// Prepare a key change for every friendship where it is our turn and
    /// [`ROTATE_SECS`] have passed since the last one. It is sent by
    /// [`Node::deliver`], like a message, until the friend is seen to have it.
    pub fn rotate_due(&self) -> usize {
        let now = self.now();
        let mut made = 0;
        {
            let mut st = self.st();
            let me = st.me();
            for fr in st.friends.iter_mut().filter(|f| !f.stale && f.next.is_none()) {
                if now.saturating_sub(fr.rotated_secs) < ROTATE_SECS {
                    continue;
                }
                let prepared = (|| {
                    let f = Friendship::import_state(&fr.mls)?;
                    if !my_turn(&me, &fr.fp, f.epoch()?) {
                        return anyhow::Ok(None);
                    }
                    let (commit, next) = f.rotate()?;
                    Ok(Some(Rotation { id: random(), commit, mls: next.export_state()?, on_relay: false }))
                })();
                if let Ok(Some(r)) = prepared {
                    fr.next = Some(r);
                    made += 1;
                }
            }
        }
        if made > 0 {
            self.changed();
        }
        made
    }

    /// The friend's key change, from a message of theirs. Taken only in their
    /// turn; a copy that comes again, or a change out of turn, changes nothing.
    fn take_rotation(&self, friend: &Fingerprint, commit: &[u8]) {
        let now = self.now();
        let mut st = self.st();
        let me = st.me();
        let Ok(fr) = st.live_friend_mut(friend) else { return };
        let taken = (|| {
            let mut f = Friendship::import_state(&fr.mls)?;
            if fr.next.is_some() || my_turn(&me, friend, f.epoch()?) {
                bail!("not their turn");
            }
            f.apply_rotation(commit)?;
            Ok(f.export_state()?)
        })();
        if let Ok(mls) = taken {
            fr.mls = mls;
            fr.rotated_secs = now;
        }
    }

    /// The epoch of the friendship with `friend`, and whether a key change of
    /// ours is waiting for them (tests and diagnostics).
    pub fn debug_epoch(&self, friend: &Fingerprint) -> Option<(u64, bool)> {
        let st = self.st();
        let fr = st.friends.iter().find(|f| &f.fp == friend)?;
        Some((Friendship::import_state(&fr.mls).ok()?.epoch().ok()?, fr.next.is_some()))
    }

    /// Handle an opened envelope; returns the id to acknowledge, if any.
    fn handle(&self, friend: &Fingerprint, env: Envelope) -> Option<MsgId> {
        match env.body {
            Body::Text(_) | Body::Image { .. } => {
                let (text, image) = match env.body {
                    Body::Text(t) => (t, None),
                    Body::Image { mime, data } => {
                        self.inner.blobs.put(&env.id, &data);
                        (String::new(), Some(ImageMeta { mime, bytes: data.len() as u32 }))
                    }
                    _ => unreachable!(),
                };
                let msg = Message { id: env.id, friend: *friend, text, sent_ms: env.sent_ms, status: Status::Received, image };
                let new = {
                    let mut st = self.st();
                    let dup = st.messages.iter().any(|m| m.id == msg.id && &m.friend == friend);
                    if !dup {
                        push_capped(&mut st.messages, msg.clone(), &*self.inner.blobs);
                    }
                    !dup
                };
                if new {
                    self.emit(Event::Message(msg));
                }
                self.changed();
                Some(env.id)
            }
            Body::Ack(ids) => {
                // Our key change acknowledged in the old epoch (had it been
                // taken, this would have opened in the new one and `next`
                // would be gone): the friend refused it. Try again next time.
                let now = self.now();
                if let Ok(fr) = self.st().friend_mut(friend) {
                    if fr.next.as_ref().is_some_and(|n| ids.contains(&n.id)) {
                        fr.next = None;
                        fr.rotated_secs = now;
                    }
                }
                for id in ids {
                    self.set_status(&id, Status::Delivered);
                }
                None
            }
            Body::Mls(commit) => {
                self.take_rotation(friend, &commit);
                self.changed();
                Some(env.id)
            }
            Body::Ping => None,
        }
    }

    /// Deliver what is queued for `friend`: directly if they answer on their
    /// rendezvous onion, else into their Relay mailbox if they have one.
    pub async fn deliver(&self, friend: &Fingerprint) -> Result<()> {
        let (queued, acks, candidates, their_relay) = {
            let st = self.st();
            let fr = st.friends.iter().find(|f| &f.fp == friend).ok_or_else(|| anyhow!("no such friend"))?;
            if fr.stale {
                bail!(STALE);
            }
            let queued: Vec<Message> =
                st.messages.iter().filter(|m| &m.friend == friend && m.status == Status::Queued).cloned().collect();
            (queued, fr.acks.clone(), fr.secret().dial_candidates(friend, self.now()), fr.relay.clone())
        };
        if queued.is_empty() && acks.is_empty() && self.rotation_of(friend).is_none() {
            return Ok(());
        }
        // Direct first.
        for onion in &candidates {
            let Ok(io) = self.inner.net.dial(onion).await else { continue };
            return self.send_direct(friend, io, &queued, &acks).await;
        }
        // Then their Relay.
        let Some(p) = their_relay else { bail!("not reachable now; it stays in the outbox") };
        let (id, token) = {
            let st = self.st();
            let s = st.friends.iter().find(|f| &f.fp == friend).unwrap().secret();
            (s.mailbox_id(friend), s.mailbox_token(friend))
        };
        if !acks.is_empty() {
            let env = Envelope::new(random(), self.now() * 1000, Body::Ack(acks.clone()));
            relay::put_message(&self.inner.net, &p, &id, &token, self.seal(friend, &env)?).await?;
            self.drop_acks(friend, &acks);
        }
        // A key change waits in the mailbox once, ahead of what follows it.
        if let Some((env, false)) = self.rotation_of(friend) {
            relay::put_message(&self.inner.net, &p, &id, &token, self.seal(friend, &env)?).await?;
            if let Ok(fr) = self.st().friend_mut(friend) {
                if let Some(n) = fr.next.as_mut().filter(|n| n.id == env.id) {
                    n.on_relay = true;
                }
            }
            self.changed();
        }
        for m in &queued {
            let env = self.envelope_of(m)?;
            relay::put_message(&self.inner.net, &p, &id, &token, self.seal(friend, &env)?).await?;
            self.set_status(&m.id, Status::OnRelay);
        }
        Ok(())
    }

    /// The message that carries our waiting key change to `friend`, and
    /// whether it is in their Relay mailbox already.
    fn rotation_of(&self, friend: &Fingerprint) -> Option<(Envelope, bool)> {
        let st = self.st();
        let n = st.friends.iter().find(|f| &f.fp == friend)?.next.as_ref()?;
        Some((Envelope::new(n.id, self.now() * 1000, Body::Mls(n.commit.clone())), n.on_relay))
    }

    fn drop_acks(&self, friend: &Fingerprint, sent: &[MsgId]) {
        if let Ok(fr) = self.st().friend_mut(friend) {
            fr.acks.retain(|a| !sent.contains(a));
        }
        self.changed();
    }

    async fn send_direct(&self, friend: &Fingerprint, mut io: BoxIo, queued: &[Message], acks: &[MsgId]) -> Result<()> {
        if !acks.is_empty() {
            let env = Envelope::new(random(), self.now() * 1000, Body::Ack(acks.to_vec()));
            write_frame(&mut io, &self.seal(friend, &env)?).await?;
            self.drop_acks(friend, acks);
        }
        // Our key change first, in the old epoch; the answer to it opens in the new.
        if let Some((env, _)) = self.rotation_of(friend) {
            write_frame(&mut io, &self.seal(friend, &env)?).await?;
            let reply = tokio::time::timeout(ACK_TIMEOUT, read_frame(&mut io)).await.map_err(|_| anyhow!("no acknowledgement"))??;
            if let Opened::Message(e) = self.open(friend, &reply)? {
                self.handle(friend, e);
            }
        }
        for m in queued {
            let env = self.envelope_of(m)?;
            write_frame(&mut io, &self.seal(friend, &env)?).await?;
            let reply = tokio::time::timeout(ACK_TIMEOUT, read_frame(&mut io)).await.map_err(|_| anyhow!("no acknowledgement"))??;
            if let Opened::Message(e) = self.open(friend, &reply)? {
                self.handle(friend, e);
            }
        }
        Ok(())
    }

    /// Deliver to every friend with something queued.
    pub async fn deliver_all(&self) {
        let fps: Vec<Fingerprint> = self.st().friends.iter().map(|f| f.fp).collect();
        for fp in fps {
            let _ = self.deliver(&fp).await;
        }
    }

    // ── listening (D2) ────────────────────────────────────────────────────────

    /// Host this week's rendezvous onion for every friend (and drop last week's).
    pub async fn refresh_listeners(&self) -> Result<()> {
        let week = week_of(self.now());
        let me = self.fingerprint();
        let _ = self.refresh_pairing().await;
        let friends: Vec<(Fingerprint, FriendshipSecret)> =
            self.st().friends.iter().filter(|f| !f.stale).map(|f| (f.fp, f.secret())).collect();
        for (fp, secret) in friends {
            if self.inner.hosts.lock().unwrap().get(&fp).is_some_and(|h| h.week == week) {
                continue;
            }
            let key = secret.rendezvous(&me, week);
            let nick = format!("rv{}", &hex(&fp)[..12]);
            let listener = self.inner.net.host(&nick, key.expanded_secret(), &key.onion_address()).await?;
            let task = tokio::spawn(self.clone().serve(fp, listener));
            self.inner.hosts.lock().unwrap().insert(fp, Hosted { week, _task: AbortOnDrop(task) });
        }
        Ok(())
    }

    /// The onions this node hosts right now (tests and diagnostics).
    pub fn debug_rendezvous_onions(&self) -> Vec<String> {
        let me = self.fingerprint();
        let week = week_of(self.now());
        self.st().friends.iter().filter(|f| !f.stale).map(|f| f.secret().rendezvous(&me, week).onion_address()).collect()
    }

    /// Stop hosting (going offline, or locking the vault).
    pub fn stop_listeners(&self) {
        self.inner.hosts.lock().unwrap().clear();
        *self.inner.pairing.lock().unwrap() = None;
    }

    async fn serve(self, friend: Fingerprint, mut l: Listener) {
        let _guard = l.guard;
        while let Some(io) = l.incoming.recv().await {
            let me = self.clone();
            tokio::spawn(async move {
                let _ = me.serve_conn(friend, io).await;
            });
        }
    }

    async fn serve_conn(&self, friend: Fingerprint, mut io: BoxIo) -> Result<()> {
        loop {
            let ct = match tokio::time::timeout(IDLE_TIMEOUT, read_frame(&mut io)).await {
                Ok(Ok(ct)) => ct,
                _ => return Ok(()),
            };
            // A frame that does not open (a replay, a stranger) ends the connection.
            let Opened::Message(env) = self.open(&friend, &ct)? else { continue };
            if let Some(id) = self.handle(&friend, env) {
                let ack = Envelope::new(random(), self.now() * 1000, Body::Ack(vec![id]));
                write_frame(&mut io, &self.seal(&friend, &ack)?).await?;
            }
        }
    }

    // ── Relay mailbox (M3) ──────────────────────────────────────────────────

    /// Fetch what friends left in our mailboxes, acknowledge it to Relay, and
    /// queue acknowledgements for the friends.
    pub async fn fetch_mailboxes(&self) -> Result<usize> {
        let (relay, me, friends) = {
            let st = self.st();
            (st.relay.clone(), st.me(), st.friends.iter().filter(|f| !f.stale).map(|f| (f.fp, f.secret(), f.cursor)).collect::<Vec<_>>())
        };
        let Some(p) = relay else { return Ok(0) };
        let mut got = 0;
        for (fp, secret, cursor) in friends {
            let (id, token) = (secret.mailbox_id(&me), secret.mailbox_token(&me));
            let items = relay::fetch(&self.inner.net, &p, &id, &token, cursor).await?;
            let Some(last) = items.last().map(|(s, _)| *s) else { continue };
            for (_, blob) in items {
                if let Ok(Opened::Message(env)) = self.open(&fp, &blob) {
                    if let Some(ack) = self.handle(&fp, env) {
                        got += 1;
                        if let Ok(fr) = self.st().friend_mut(&fp) {
                            fr.acks.push(ack);
                        }
                    }
                }
            }
            if let Ok(fr) = self.st().friend_mut(&fp) {
                fr.cursor = last;
            }
            self.changed();
            relay::ack(&self.inner.net, &p, &id, &token, last).await?;
        }
        Ok(got)
    }

    // ── directory (D5) ────────────────────────────────────────────────────────

    /// Leave a sealed "my Relay is X" record for each friend, on our current
    /// Relay and on those we used before (where friends will look).
    pub async fn publish_directory(&self) -> Result<()> {
        let (me, current, mut targets, friends) = {
            let st = self.st();
            let mut t = st.previous_relay.clone();
            t.extend(st.relay.clone());
            (st.me(), st.relay.clone(), t, st.friends.iter().filter(|f| !f.stale).map(|f| f.secret()).collect::<Vec<_>>())
        };
        targets.dedup();
        let week = week_of(self.now());
        let rec = serde_json::to_vec(&DirectoryRecord { relay: current, at: self.now() })?;
        for p in &targets {
            for s in &friends {
                let sealed = seal_labelled(&s.directory_key(&me), DIRECTORY_LABEL, &rec);
                for w in [week, week + 1] {
                    relay::put_record(&self.inner.net, p, &s.directory_id(&me, w), &s.directory_token(&me), sealed.clone()).await?;
                }
            }
        }
        Ok(())
    }

    /// Ask the friend's (last known) Relay whether they moved; follow it.
    pub async fn lookup(&self, friend: &Fingerprint) -> Result<Option<String>> {
        let (p, s) = {
            let st = self.st();
            let f = st.friends.iter().find(|f| &f.fp == friend).ok_or_else(|| anyhow!("no such friend"))?;
            (f.relay.clone(), f.secret())
        };
        let Some(p) = p else { return Ok(None) };
        let week = week_of(self.now());
        for w in [week, week.saturating_sub(1)] {
            let Some(blob) = relay::get_record(&self.inner.net, &p, &s.directory_id(friend, w)).await? else { continue };
            let plain = open_labelled(&s.directory_key(friend), DIRECTORY_LABEL, &blob)?;
            let rec: DirectoryRecord = serde_json::from_slice(&plain)?;
            if let Some(newp) = rec.relay.clone() {
                if newp != p {
                    self.st().friend_mut(friend)?.relay = Some(newp.clone());
                    self.changed();
                    self.emit(Event::FriendMoved { fp: *friend, relay: newp });
                }
            }
            return Ok(rec.relay);
        }
        Ok(None)
    }

    /// One round of background work: listeners, pairings, mailbox, outbox.
    pub async fn tick(&self) {
        let _ = self.refresh_listeners().await;
        let _ = self.poll_pairings().await;
        let _ = self.fetch_mailboxes().await;
        self.rotate_due();
        self.deliver_all().await;
    }
}

/// Add a message, dropping the friend's oldest past [`HISTORY_CAP`] (and its
/// image's bytes).
fn push_capped(v: &mut Vec<Message>, m: Message, blobs: &dyn Blobs) {
    let f = m.friend;
    v.push(m);
    let n = v.iter().filter(|x| x.friend == f).count();
    if n > HISTORY_CAP {
        if let Some(i) = v.iter().position(|x| x.friend == f) {
            let old = v.remove(i);
            if old.image.is_some() {
                blobs.remove(&old.id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_relay_is_read_from_its_code_or_its_address() {
        let onion = pharos_rendezvous::onion_address(&[4u8; 32]);
        let code = pharos_id::RelayCode::new(&onion, "Pi").unwrap().to_text();
        let want = |name: Option<&str>| Some(RelayTarget { onion: onion.clone(), name: name.map(String::from), owner: None });
        assert_eq!(parse_relay(&code).unwrap(), want(Some("Pi")));
        // An owner's code is the same Relay, with the key to its status.
        let owner = pharos_id::OwnerCode::new(&onion, "Pi", [8; 32]).unwrap().to_text();
        let key = OwnerKey { onion: onion.clone(), token: [8; 32] };
        assert_eq!(parse_relay(&owner).unwrap(), Some(RelayTarget { onion: onion.clone(), name: Some("Pi".into()), owner: Some(key.clone()) }));
        assert_eq!(OwnerKey::from_bytes(&key.to_bytes()), Some(key));
        assert_eq!(OwnerKey::from_bytes(b"junk"), None);
        assert_eq!(parse_relay(&format!(" {} ", code.to_uppercase())).unwrap(), want(Some("Pi")));
        assert_eq!(parse_relay(&onion).unwrap(), want(None));
        assert_eq!(parse_relay(&onion.to_uppercase()).unwrap(), want(None));
        assert_eq!(parse_relay(onion.trim_end_matches(".onion")).unwrap(), want(None));
        assert_eq!(parse_relay("  ").unwrap(), None, "empty: no Relay");
        let mut typo = onion.clone().into_bytes();
        typo[0] = if typo[0] == b'a' { b'b' } else { b'a' };
        assert!(parse_relay(std::str::from_utf8(&typo).unwrap()).unwrap_err().to_string().contains("checksum"));
        assert!(parse_relay("pharos-relay:XYZ").is_err());
        assert!(parse_relay("pharos-card:AAAA").is_err());
        assert!(parse_relay("ąę").is_err(), "non-ASCII input does not panic");
    }

    #[test]
    fn a_state_saved_before_images_is_read_and_moved_on() {
        let old = v1::State {
            device: [1; 32],
            name: "Alice".into(),
            relay: Some("x.onion".into()),
            previous_relay: vec![],
            friends: vec![],
            messages: vec![v1::Message { id: [2; 16], friend: [3; 16], text: "hi".into(), sent_ms: 5, status: Status::Delivered }],
            pending: vec![],
        };
        let bytes = postcard::to_stdvec(&old).unwrap();
        let s = State::from_bytes(&bytes).unwrap();
        assert_eq!((s.name.as_str(), s.relay.as_deref()), ("Alice", Some("x.onion")));
        assert_eq!(s.messages[0].text, "hi");
        assert_eq!(s.messages[0].image, None);
        // Saved again, it is the new format, and reads back the same.
        let again = s.to_bytes();
        assert!(again.starts_with(STATE_V4));
        assert_eq!(State::from_bytes(&again).unwrap().messages, s.messages);
    }

    fn quiet(state: State, net: &net::MemNet) -> Node<net::MemNet> {
        let (n, mut rx) = Node::new(state, net.clone(), Arc::new(|| 1_790_000_000));
        tokio::spawn(async move { while rx.recv().await.is_some() {} });
        n
    }

    /// A friendship from before the post-quantum suite: the friend and what
    /// was said are kept, nothing is sent or hosted for it, and pairing again
    /// takes its place.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_friend_from_before_post_quantum_is_kept_and_paired_again() {
        let net = net::MemNet::default();
        let bob = quiet(State::new("Bob"), &net);
        let (bob_fp, bob_device) = (bob.fingerprint(), bob.st().key().public());
        let msg = |id: u8, text: &str, status| Message { id: [id; 16], friend: bob_fp, text: text.into(), sent_ms: 5, status, image: None };
        let old = v2::State {
            device: DeviceKey::generate().to_bytes(),
            name: "Alice".into(),
            relay: None,
            previous_relay: vec![],
            friends: vec![v2::Friend {
                fp: bob_fp,
                name: "Bob".into(),
                device: bob_device,
                secret: [9; 32],
                mls: b"{\"an old-suite group\":true}".to_vec(),
                relay: None,
                added_secs: 77,
                last_seen_secs: Some(88),
                cursor: 4,
                acks: vec![[1; 16]],
            }],
            messages: vec![msg(2, "from before", Status::Delivered), msg(3, "never left", Status::Queued)],
            pending: vec![Pending { token: [0; 16], mls: vec![1], created_secs: 1 }],
        };
        let mut bytes = STATE_V2.to_vec();
        bytes.extend(postcard::to_stdvec(&old).unwrap());
        let alice = quiet(State::from_bytes(&bytes).unwrap(), &net);

        let f = &alice.friends()[0];
        assert!(f.needs_pairing && f.name == "Bob");
        assert_eq!(alice.messages(&bob_fp).len(), 2, "what was said is kept");
        assert!(alice.st().pending.is_empty(), "cards of the old suite are dropped");
        let err = alice.queue(&bob_fp, "hello").unwrap_err().to_string();
        assert!(err.contains("pair again"), "{err}");
        assert!(alice.deliver(&bob_fp).await.is_err());
        alice.refresh_listeners().await.unwrap();
        assert!(alice.debug_rendezvous_onions().is_empty(), "nothing is hosted for it");
        // Saved and read again, it is still waiting.
        assert!(State::from_bytes(&alice.snapshot()).unwrap().friends[0].stale);

        // Pairing again replaces it; the history and the day they met stay.
        let code = alice.my_pair_code().await.unwrap();
        alice.refresh_pairing().await.unwrap();
        bob.scan(&code).await.unwrap();
        let f = &alice.friends()[0];
        assert!(!f.needs_pairing);
        assert_eq!(alice.friends().len(), 1);
        assert_eq!(alice.st().friends[0].added_secs, 77);
        assert_eq!(alice.messages(&bob_fp).len(), 2);
        bob.refresh_listeners().await.unwrap();
        alice.send(&bob_fp, "hello again").await.unwrap();
        assert!(bob.messages(&alice.fingerprint()).iter().any(|m| m.text == "hello again"));
    }

    async fn paired(net: &net::MemNet) -> (Node<net::MemNet>, Node<net::MemNet>) {
        let (a, b) = (quiet(State::new("Alice"), net), quiet(State::new("Bob"), net));
        let s = b.scan_card(&a.my_card().unwrap()).await.unwrap();
        a.accept_reply(&s.reply.unwrap()).unwrap();
        // The one whose turn the first key change is, first.
        if a.fingerprint() < b.fingerprint() { (a, b) } else { (b, a) }
    }

    /// A state saved by the first post-quantum build (format 3) reads as it
    /// was, with every friendship's key change due from when it was made.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_state_saved_before_key_changes_is_read_and_moved_on() {
        let net = net::MemNet::default();
        let (first, second) = paired(&net).await;
        let st = first.st().clone();
        let old = v3::State {
            device: st.device,
            name: st.name.clone(),
            relay: None,
            previous_relay: vec![],
            friends: st
                .friends
                .iter()
                .map(|f| v3::Friend {
                    fp: f.fp,
                    name: f.name.clone(),
                    device: f.device,
                    secret: f.secret,
                    mls: f.mls.clone(),
                    relay: None,
                    added_secs: 123,
                    last_seen_secs: None,
                    cursor: 0,
                    acks: vec![],
                    stale: false,
                })
                .collect(),
            messages: vec![],
            pending: vec![],
            pairing: None,
        };
        let mut bytes = STATE_V3.to_vec();
        bytes.extend(postcard::to_stdvec(&old).unwrap());
        let read = State::from_bytes(&bytes).unwrap();
        assert_eq!((read.friends[0].rotated_secs, read.friends[0].next.is_none()), (123, true));
        // It still talks to the friend, and its key change is long due.
        let again = quiet(read, &net);
        second.refresh_listeners().await.unwrap();
        again.send(&second.fingerprint(), "still here").await.unwrap();
        assert_eq!(second.messages(&again.fingerprint())[0].text, "still here");
        assert_eq!(again.rotate_due(), 1);
    }

    /// A key change out of turn is not taken, and one the friend refuses is
    /// given up (to be tried again when next due), not sent for ever.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_key_change_out_of_turn_is_ignored_and_a_refused_one_is_dropped() {
        let net = net::MemNet::default();
        let (first, second) = paired(&net).await;
        let (f1, f2) = (first.fingerprint(), second.fingerprint());

        // The second makes one anyway (a build that does not keep the turns).
        let commit = Friendship::import_state(&second.st().friends[0].mls).unwrap().rotate().unwrap().0;
        first.take_rotation(&f2, &commit);
        assert_eq!(first.debug_epoch(&f2), Some((1, false)));

        // The first prepares its own; a second copy of the friendship cannot be made meanwhile.
        first.st().friends[0].rotated_secs = 0;
        assert_eq!(first.rotate_due(), 1);
        assert_eq!(first.rotate_due(), 0);
        let id = first.st().friends[0].next.as_ref().unwrap().id;
        // The friend acknowledges it without moving on: sealed in the old epoch.
        let ack = second.seal(&f1, &Envelope::new([7; 16], 0, Body::Ack(vec![id]))).unwrap();
        let Opened::Message(env) = first.open(&f2, &ack).unwrap() else { panic!() };
        first.handle(&f2, env);
        assert_eq!(first.debug_epoch(&f2), Some((1, false)), "given up");
        assert_eq!(first.rotate_due(), 0, "until it is due again");
        // Nothing is broken: they still read each other.
        second.refresh_listeners().await.unwrap();
        first.send(&f2, "fine").await.unwrap();
        assert_eq!(second.messages(&f1)[0].text, "fine");
    }
}
