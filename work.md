# Pharos — engineering journal

## Names (the owner, 2026-11-05)

"Rename enigma to Vesper and nautes to enigma." The original messenger in
belisario (`apps/enigma`) is now **Vesper** (`apps/vesper`, `com.spectrumaipl.vesper`),
and this client, built here as Nautes, is now **Enigma** (`enigma/`,
`com.spectrumaipl.enigma`, storage keys `enigma:*`). Older notes in this file
were rewritten to the new names: "Vesper" there means the app this one was
forked from, "Enigma" this client.

## Relay (the owner, 2026-11-06)

"Replace name proteus to name relay." The server is now **Relay**: folder `relay/`,
crate and binary `relay`, `/etc/relay`, `/var/lib/relay`, `relay.sqlite`, the
code `pharos-relay:…`, and the words in Enigma (EN, and PL as "serwer Relay"
where Polish needs a case). Two values keep the former name because data
depends on them: the master key's derivation labels (`"proteus 2026 …"`) and
the onion's keystore nickname (`host("proteus")`). Older notes below were
rewritten to the new name.

## The request (the owner, 2026-11-05)

A new project, **Pharos** ("a lighthouse in the dark"): short messages over
Tor, encrypted with Ferrozine. Fork Belisario keeping only Vesper, with its
code history, and cut it down to short messages via Tor. The server is
**Relay** (axum, slim, must run on a Raspberry Pi); the client is
**Enigma** (Rust, Tauri), built from Vesper's code.

Chosen from the earlier analysis (Belisario session, 2026-11-05):

- **D1** exchange once, out of band: the first contact is a QR code or text card.
- **D2** rendezvous onions derived after pairing, to keep finding each other.
- **D5** a directory onion on the Pi.
- **M3** the Raspberry Pi as the always-on member: a mailbox for offline friends.

## Relay is optional (the owner, 2026-11-05)

"In theory, Enigma should work without Relay, but Relay should make
things easier." So:

| | Without Relay | With Relay |
|---|---|---|
| First contact | D1: QR or text card | the same |
| Reaching a friend | D2: rendezvous onions, direct | the same, first choice |
| Friend offline | the message waits in a local outbox (sealed, in the vault) and is retried while Enigma runs; it arrives when both are online at once | left in the friend's mailbox (M3), fetched when they come online |
| Friend lost (new device, onion changed) | pair again (D1) | found again through the directory (D5) |

Nothing in Enigma requires a Relay address: pairing works without one, and
a Relay can be added to a friendship later (a new contact-card field
exchanged over the sealed channel). Tests cover both modes (5.2).

## Stage 1 — Fork and cut down

**1.1 (done 2026-11-05).** `git filter-repo` over Belisario's `dev_halo26`
(2,149 commits) kept these paths with their history (1,049 commits):
`apps/vesper/`, `crates/ferrozine/`, `crates/rotor/`,
`vendor/zirconium/crates/rotor/gervasius/`, `packages/petalite/`,
`packages/calendula/`, `scripts/`, `LICENSE`. Authors and dates are kept.
The tree still has Belisario's layout, so nothing builds yet (no root
workspace); 1.2 fixes that.

**1.2 Layout.** `enigma/` (from `apps/vesper/`), `relay/`, `crates/`
(ferrozine, rotor, gervasius, the new pharos-* crates), `packages/` (petalite,
calendula), one root `Cargo.toml` workspace and `package.json` workspaces.
Moves are done with `git mv`, so history follows.

**1.3 Cut.** Removed, not hidden behind features:
- iroh transport (`p2p_iroh.rs`) and the Mainline DHT (`p2p_dht*.rs`);
- calls (`vox.rs`), file transfer (`file_xfer.rs`), calendar, the editions
  (Standard / Professional), `limbo/`;
- the invite variants not needed for D1.

Kept: arti (`tor.rs`, `p2p_tor.rs`), MLS and the encrypted vault, the chat UI
core, petalite, i18n EN/PL. "Privacy HP" (the cost of exposing actions) is
worth keeping for presence and directory publishing; decision PD9.

**1.4 Rename.** Bundle id, product name, words, icons. Vesper's remaining
tests must pass before Stage 2 starts.

**1.5 Scripts and CI.** A `tests.sh` per part; a GitHub workflow running cargo
and vitest on push.

### Stage 1 done — notes (2026-11-05)

- Cut: iroh/DHT/gossip, vox (calls, audio), file transfer, calendar, contacts tab, invites over iroh, `limbo/`, editions/feature flags except `pin_unlock`. Tor is always on (`default_use_tor` = true; no switch).
- Composer is text-only with a length counter; the cap is `policy.maxMessageChars` (1000) in `enigma/src/config/app.ts`. Relay must enforce the same cap (Stage 3).
- Renamed: crate `enigma` / `enigma_lib`, bundle id `com.spectrumaipl.enigma`, views `Enigma*View`, assets `assets/enigma/`, storage keys `enigma:*`. Icons are still Vesper's artwork (new art: Stage 6).
- Leftovers for later stages:
  - `packages/rakotis/src/useChatChannel.ts` still has iroh-shaped branches (ticket/peer paths); rewrite in Stage 4.
  - `enigma/src-tauri/privacy_hp.yaml` keeps clearnet/DHT entries that nothing charges any more; decide with PD9.
  - Tab-visibility tests were removed with the tabs (only Chat is left).
  - `enigma/dromon.yaml` and `scripts/tests_lib.sh` are Belisario build-driver leftovers, unused.
- Scripts: root `tests.sh` (`js` | `rust`), root `run_dev.sh [profile]`, `.github/workflows/ci.yml`.
- Results: enigma vitest 437, rakotis 444, petalite 186, calendula 16, vue-tsc clean, `cargo test` enigma + crates pass.

## Stage 2 — Shared core

**2.1 `pharos-wire`.** Vesper's Tor framing (4-byte length prefix) with a
binary body (Borsh or CBOR instead of JSON), a version byte, and message kinds:
`Deliver`, `Ack`, `MailboxPut`, `MailboxFetch`, `DirectoryPut`,
`DirectoryGet`. Every frame has a hard size cap. Short messages: proposed
1,000 characters of text (PD7).

**2.2 `pharos-seal`.** "Encrypted with Ferrozine" means Ferrozine's sealed
rooms: MLS through rotor (OpenMLS). Ferrozine is built on iroh, which cannot
run over Tor (QUIC/UDP; Tor carries streams only), so the sealing part is
used without iroh: a feature that leaves iroh out of Ferrozine, or a small
crate taken from it. A friendship is a two-member MLS group; a small group is
an MLS group (PD8). Forward secrecy and post-compromise security come from MLS.

**2.3 `pharos-tor`.** From `p2p_tor.rs`: arti client with a per-profile
state directory (stable onion identities), hosting onion services, dialing,
per-frame write timeouts, handshake read caps. Used by Enigma and Relay.

**2.4 `pharos-rendezvous` (D2).** At pairing, the two friends agree a
friendship secret (from the MLS group's exporter secret). Each week:
`seed = HKDF(secret, "pharos/rendezvous/v1" || year || week)`, an Ed25519 key
from the seed, and its v3 `.onion` address. Both compute the same address; the
friend who "owns" the direction hosts it (two addresses per friendship, one
per side, so each hosts its own). Clock skew: the current and the previous
week are tried. Test vectors pin the derivation.

**2.5 Identity.** A device key (Ed25519) and its fingerprint, shown on both
sides at pairing. Heliodor (Belisario's identity system) is left for later,
to keep this small (PD10).

### Stage 2 done — notes

- `pharos-wire`: `Envelope { v, id, sent_ms, body: Text | Ack | Mls | Ping }` (postcard); text cap 1000 characters, checked on both encode and decode; padding to 512 / 2048 / 8192 bytes (32 KiB multiples for MLS handshakes) inside the seal; u32 frames capped at 64 KiB, refused before allocation.
- `pharos-seal`: `Friendship` over rotor's MLS (start / join / seal / open / export / import); the friendship secret is the MLS exporter at pairing (`pharos/friendship/v1`), stored, since it changes with each epoch. `seal_labelled` / `open_labelled`: XChaCha20-Poly1305 with the label as associated data (directory records, Relay at rest).
- `pharos-rendezvous`: HKDF-SHA256 (salt `pharos/rendezvous/v1`) from the friendship secret: weekly onion key per host, mailbox id and token, directory id (weekly), key and token. Dial candidates: this week, last week, next week. Test vectors pinned.
- `pharos-tor`: arti start / host (arti's own key) / host_with_key (`experimental-api`'s `launch_onion_service_with_hsid`) / dial with timeout. Test: the onion arti publishes for a derived key equals pharos-rendezvous' address.
- `pharos-id` (2.5, a fifth crate): ed25519 device key, fingerprint (SHA-256, 16 bytes; shown as six groups of four), signed `ContactCard` (name, device key, MLS key package, optional Relay onion, one-time pairing token, 7-day expiry) and `PairReply` (the scanner's card + MLS welcome, bound to the card it answers), as `pharos-card:` / `pharos-reply:` base32 text for QR or paste.


## Stage 3 — Relay

**3.1 Slim axum over arti.** Relay never listens on a clearnet port: arti
hosts its onion service, and each incoming onion stream is served by
hyper/axum as a connection (axum's `serve` on a custom stream source). Small
dependency set: axum without the macros feature, `tower` limits, tokio with
only `rt` + `net` + `time`; no TLS (Tor's onion transport is already end to
end). Target: idle memory under 64 MB on a Pi 4.

**3.2 Mailbox (M3).** A mailbox is an opaque id (random, 32 bytes) that only
its owner and the friends it was given to know. Relay stores sealed blobs
per mailbox, padded to fixed sizes, until the owner fetches and acknowledges
them or they expire (proposed 14 days). Quotas per mailbox. Relay is
"always on" but **not an MLS member**: it holds no keys and cannot read a
message. (M3's "always-on member" is met as a member of the protocol, not of
the encrypted groups; PD3.)

**3.3 Directory (D5).** A record says "this friendship's current onion is X",
sealed so only that friend can open it, signed by the publisher, stored under
a lookup id derived from the friendship secret (so Relay cannot tell who it
belongs to), with an expiry. Used when the rendezvous onion is not answering
(new device, moved state).

**3.4 Access.** Capability tokens: a mailbox's write token is given to
friends at pairing, its read token stays with the owner. Rate limits per
token and in total; size caps; all requests over Tor, so no IP addresses are
seen or logged.

**3.5 Storage.** One SQLite file (bundled, WAL), with a schema version, an
expiry sweep and a `relay backup` command. A full disk refuses new puts
with a reason; nothing else breaks.

**3.6 Raspberry Pi.** A cross-compiled aarch64 binary
(`aarch64-unknown-linux-gnu`), a systemd unit with hardening (DynamicUser,
ProtectSystem, a state directory), a config file (quotas, expiries), an
install guide. arti's state lives under the state directory; its keys are the
Relay onion identity and are backed up with it.

### 3.7 At rest (the owner, 2026-11-05: "like in s3-like buckets of Zirkel")

Three layers, as Zirkelite does it (zirkelite `docs/security.md`, `src/diskcrypt.rs`, `docs/disk-encryption.md`):
1. End to end: what Enigma leaves on Relay is already sealed (MLS / the friendship key), like Zirkel's encrypted buckets.
2. A master key: `master.key` beside the config, mode 0600, refused if group or others can read it. Every stored value (mailbox blob, token hash, directory record) is sealed with XChaCha20-Poly1305 under a label naming its table and row, so a value moved to another row does not open. The database alone gives away counts and sizes, not contents. Back up the database and the key separately.
3. The disk: `relay check` reads `/proc/self/mountinfo` and `/sys/dev/block` and says whether the data folder is on dm-crypt (encrypted / not encrypted / unknown); `serve` warns at start unless encrypted. A guide for LUKS on the Pi's SD card or a USB disk.


### 3.8 Its page and its code (the owner, 2026-11-05)

"Relay exports its QR code as text or image via a simple static HTML website
accessible via Tor Browser if you know its Tor address, and Enigma can use this
code to connect to it."

- `relay/src/page.rs`: `/` (English), `/pl` (Polish), `/relay-qr.png`,
  `/relay.txt`, merged into the router once the onion is known (after Tor
  hosts it; with `--tcp`, from the last `onion.txt`). Made once at start; no
  JavaScript and no SVG (both are off at Tor Browser's "Safest" level), a strict
  CSP, `nosniff`, `no-referrer`, `DENY` framing. The name is HTML-escaped.
- The code is `pharos-id::RelayCode` (`pharos-relay:` + base32 of postcard
  `{v, onion key, name}`); the address is derived from the key, so a code
  cannot carry a typo. `qrcodegen` makes the QR, `png` the image; a test
  decodes the served PNG with `rqrr`, as a phone camera would, and gets the
  code back.
- `relay code` prints the code, the QR in half blocks for a terminal, and
  with `--png` writes the image. Config: `name` (default "Relay"), `page`
  (default true).
- Enigma: `pharos_node::parse_relay` takes the code or a bare address
  (`pharos_rendezvous::parse_onion` checks the v3 checksum and version, so a
  mistyped address is refused instead of tried); "You and your Relay" has a
  camera button, says when it is connecting, and keeps the dialog open with the
  reason when it fails; the sidebar shows the Relay in use; a Relay code
  pasted as a friend says where it goes. The name inside a code is not stored:
  the saved state's format is unchanged.
- Tests: the page (code on it, QR decodes to it, no script, headers, both
  languages, escaping), the code (round trip, any case, typos), the parser, an
  end-to-end run where Enigma reads the code from a real Relay' page and then
  pairs and leaves a message through it, and the window.

### Stage 3 done — notes

(Restored 2026-11-05: an earlier edit of this file dropped this section and
the Stage 3–5 headings.)

- `relay/`: axum 0.8 (http1 only) served per connection through hyper on arti's onion streams; `--tcp` is loopback-only, for tests and development. No clap, no tracing: `init`, `check`, `serve`, `status`, `backup` (and, with 3.8, `code`).
- Mailbox: the first PUT with a token creates the mailbox (its id and token come from the friendship secret, so only the two friends can know them); GET after a sequence number; POST ack up to one. Quotas: 500 messages, 40 KiB each, 10 000 mailboxes, 14 days. Directory records: owned by the first writer's token, 2 KiB, 15 days, GET needs only the id. Pairing drop-off: one-time, taken once, 7 days.
- Access: per-id requests per minute (Tor hides addresses, so ids are what can be counted), a body limit, at most 32 connections at once, a 30 s header timeout and a 120 s connection cap.
- At rest (3.7): `master.key` 0600 (refused otherwise); BLAKE3-derived sub-keys seal every value (XChaCha20-Poly1305, label `table/hashed-id/seq`) and key-hash every id and token. A test greps the database, WAL and a backup for ids, tokens and contents. `diskcrypt.rs` is Zirkelite's. `docs/disk-encryption.md` adds Adiantum for Pis without AES and a key file on a separate stick (a Pi has no TPM).
- SQLite WAL with `synchronous=FULL`; `VACUUM INTO` backups.
- Pi: `.cargo/config.toml` cross-links with `aarch64-linux-gnu-gcc`; the binary is 14 MB stripped, needs glibc 2.34 (Bookworm has 2.36), and was run under qemu-aarch64 against a database the x86 build made. About 10 MB RSS on loopback; arti adds its directory (budget 60–120 MB, `MemoryMax=256M` in the unit). systemd unit hardened; `.deb` metadata for cargo-deb with a postinst that creates the user and runs `init`.

## Stage 4 — Enigma

**4.1 The window.** From Vesper's chat: friends, a conversation, a compose
box with the length cap, delivery state (sent directly, left on Relay,
delivered, read), settings (Relay address, passphrase, language, theme).

**4.2 Pairing (D1).** A contact card: device fingerprint, an MLS key package,
the first rendezvous parameters, the Relay onion address and a mailbox
write token. Shown as a QR code and as text; both sides confirm the
fingerprint (a short code read aloud).

**4.3 Friendship (D2).** For each friend, host this week's own rendezvous
onion and dial theirs when there is something to send or a presence check
is due. Delivery is direct when both are online.

**4.4 Offline (M3).** If the friend's onion does not answer within a timeout,
the sealed message goes to their mailbox on Relay. Enigma fetches its own
mailbox on start and on a randomised schedule, and acknowledges what it read.

**4.5 Directory (D5).** On start and when its onion changes, Enigma publishes
sealed records for its friends; when a friend's rendezvous onion fails, it
looks them up.

**4.6 Local state.** Vesper's vault: encrypted at rest behind a passphrase.
Notifications for new messages.

### Stage 4 done — notes

- The engine is a crate, `crates/pharos-node`, so it is tested without a window: `Node<N: Net>` with `TorNet` (arti, `pharos-tor`) in the app and `MemNet` (in-process streams, plus routing an "onion" to a loopback Relay) in tests. Its whole state is one postcard `State`, saved by the app in the vault (`pharos/state`) on every `Event::Changed`.
- Pairing: each shown card carries its own MLS key package and a one-time token, kept as a pending entry for a week. Scanning a card starts the MLS group and gives a `PairReply`; it is left on the card owner's Relay under the token when the card names one (the owner's `poll_pairings` takes it), and otherwise shown as a QR / text. A welcome opens only for the key package it was made for, so a reply is matched to its card by trying the pending entries.
- Direct: per friend, this week's rendezvous onion (key from the friendship secret and *our* fingerprint); dialling tries this week, last week, next week. One frame per message; every text is answered by a sealed `Ack` on the same connection.
- Offline: the outbox keeps `Queued` messages and retries each round (60 s). If the friend's card or directory record names a Relay, the message goes to their mailbox instead (`OnRelay`) and becomes `Delivered` when their acknowledgement arrives (directly, or through *our* mailbox). Acknowledgements we owe ride with the next delivery.
- Directory: when we set or change our Relay, a sealed `{relay, at}` record goes, per friend, to the current and previous Relay for this week and the next; a friend's `lookup` follows it to the new address.
- Enigma: `src-tauri/src/pharos.rs` (commands `pharos_*`, events `pharos://message|status|friends`, a notification that says who wrote but not what), started after unlock, stopped on lock. Its own arti instance in `profiles/<p>/pharos-tor/` (rendezvous keys are derived, so nothing there is secret beyond the vault). `EnigmaFriendsView.vue` is the first tab: friends, a conversation with statuses, a 1000-character composer, pairing (QR, copy, paste, camera), name and Relay.
- Vesper's rooms remain as the second tab, "Groups" (small groups over the captain relay). Two arti clients run while both are in use; merging them is a later cleanup.
- Tests: pharos-node 7 end-to-end (without Relay; weekly rotation and clock skew; mailbox, pairing drop-off and acks with a real Relay; directory move; restart from a snapshot; hostile cards, replies, frames); `friendsView.test.ts` 5.


## Stage 5 — Security and tests

**5.1 Threat model.** What each party learns:
- **Tor** sees nothing of content and no addresses beyond its circuits.
- **Relay** sees mailbox ids, blob sizes (padded) and timing, never content
  or who is who.
- **A friend** sees what you send them.
- **A stolen device**: the vault behind a passphrase.

Fetch on a randomised schedule and pad blobs to limit timing and size
signals.

**5.2 Tests.**
- Rust unit tests and protocol vectors (rendezvous, wire).
- Relay over an in-memory transport (no Tor) for speed.
- Enigma vitest.
- One end-to-end run over real Tor (slow; on demand).

**5.3 Hostile inputs.** Oversized and malformed frames, replayed blobs,
token guessing, quota abuse, a full disk.

## Stage 6 — Release

**6.1** PROTOCOL.md (wire, rendezvous derivation, Relay API), README,
technology.md, THIRD_PARTY.md.

**6.2** Enigma: Linux .deb / .rpm, Windows; Android later (arti works there
but is heavy on battery). Relay: aarch64 binary and a .deb for Raspberry Pi
OS.

### Stages 5 and 6 done — notes

- 5.1 [SECURITY.md](SECURITY.md): who learns what (network, relays, a friend, Relay' operator, a thief of its disk or of your device); known gaps: a fixed 60 s fetch schedule shows Relay when you are online, message counts per mailbox are visible, no cover traffic, the rendezvous derivation has no forward secrecy, one device per identity.
- 5.2 A real bug found by the real-Tor test: arti's rustls had no process crypto provider (it cannot choose when several crates enable backends). `Tor::start` now installs ring. That test (`pharos-node/tests/real_tor.rs`, ignored) could not run here: this sandbox reaches the outside only through an HTTPS proxy, so Tor never bootstraps. It runs in `.github/workflows/real-tor.yml`, by hand.
- 5.3 Added: replayed and reflected MLS messages do not open; a full disk (SQLite `max_page_count`) fails the request, rolls back, and the server keeps working.
- 6.1 PROTOCOL.md (formats, derivations, the Relay API), README, technology.md and READMEs headed for Enigma, THIRD_PARTY.md for enigma (851 crates, 125 npm) and relay (597 crates) from `scripts/third_party.mjs`.
- 6.2 `release.yml`: Enigma on Linux and Windows (`tauri build`), Relay for arm64 (binary and `.deb`). Built here: `relay_0.1.0-1_arm64.deb` (4.4 MB; depends `libc6 (>= 2.34)`, pinned, because cargo-deb took the build host's 2.39, which Bookworm could not install); the amd64 build of the same package installed with dpkg: it created the user, a 0600 master key, and `status` answered.
## Decisions for the owner (PD1–PD10)

- **PD1.** Fork with history via `git filter-repo` (done, 1.1).
- **PD2.** One repository, three parts: `enigma/`, `relay/`, `crates/`.
- **PD3.** Relay is always on, but not a member of any encrypted group: it
  never has keys (M3 as "member of the protocol").
- **PD4.** Relay is reachable only as an onion service; no clearnet port.
- **PD5.** D1 then D2: pairing by QR or text, then rendezvous onions rotating
  weekly, two per friendship (one per side).
- **PD6.** D5 directory records sealed per friend, under lookup ids Relay
  cannot link to people.
- **PD7.** Short means short: 1,000 characters of text, no attachments.
- **PD8.** 1:1 first; small groups (MLS groups, up to about a dozen) as a
  later step.
- **PD9.** Keep Vesper's "Privacy HP" for exposing actions (presence,
  publishing), or drop it to stay minimal.
- **PD10.** Device keys only for now; Heliodor identities later if wanted.
- **PD11 (the owner).** Enigma works without Relay; Relay is an optional
  helper for offline delivery and for finding friends again.

## Stage 11 — post-quantum (the owner, 2026-12-21: "Start with post quantum, slint later")

The plan after Stage 6 (2026-12-21, from Vesper's later work): 7 remove
Privacy HP; 8 a Slint trial; 9 Enigma on Slint, Friends; 10 privacy on the
device (30-day delete, "over my shoulder", screenshots); 11 protocol v2
(post-quantum, key rotation); 12 Groups in Rust with a signed authority log;
13 release tooling. The owner chose to start with 11.

- **The suite.** `rotor_core` is Vesper's (0.1.12 and later): X-Wing through
  `openmls_libcrux_crypto`. Measured before and after: key package 279 →
  2,649 bytes, welcome 785 → 5,429, card text 712 → 4,504 characters, reply
  1,698 → 9,129, a friendship's saved MLS state 27 → 90 kB. A sealed message
  is the same (658 bytes in the 512 bucket, 2,194 in the 2,048 one).
- **The QR problem.** A QR code holds at most 4,296 characters, and a phone
  reads far fewer comfortably. Splitting would take about four codes for a
  card and eight for a reply. So the QR is now a pairing code (device key and
  a 16-byte secret, 92 characters) and the card and reply cross an onion
  derived from it, hosted by the code's owner. One scan, no second QR. The
  cost: both must be online, with Tor up, to pair by QR; before, two phones
  with no network could pair. The whole card as text still pairs people who
  are not online together.
- **Not measured:** how long a newly hosted pairing onion takes to become
  reachable on the real Tor network. The scanner retries for two minutes;
  `real_tor.rs` now pairs by code, and must be run by hand.
- **Old friendships** are read from state formats 1 and 2 as "pair again"
  (the owner's choice): history kept, nothing sent or hosted, replaced on the
  next pairing with the same device.
- **Key changes (11.6, the owner: "go on with weekly key rotation").** Neither
  app had them. Three choices, and why:
  - *Turns, not a fixed committer.* A commit replaces only its sender's leaf
    key; if one side always committed, the other's key would never change and
    reading that device once would last for ever. Turns by epoch parity and
    fingerprint order also mean two commits can never meet. To give each side
    a weekly change the epoch moves every half week.
  - *Prepared, not merged.* MLS has no way back from a merged commit, and a
    message sealed in the new epoch cannot be opened before the commit. Over
    a mailbox the order is not ours to keep. So the committer merges on a
    copy and keeps writing in the old epoch until something from the friend
    opens in the new one; only then is the copy taken into use.
  - *The commit rides in an envelope* (`Body::Mls`, there since Stage 2 and
    unused), so it has an id, is padded, acknowledged and de-duplicated like
    any message, and a copy that comes twice does not end the session.
  rotor_core gained `self_update` and `keep_past_epochs` (a local change to
  the crate taken from Vesper; rooms keep 0, friendships 1).
- **Found on the way:** `a_screenshot_goes_whole_directly_and_through_relay`
  failed about once in 40 runs before any of this (a dial reaching a listener
  between `stop_listeners` and its task being dropped); the test now waits.
- **Open:** the state's size (rotor writes its storage
  as a JSON array of numbers, about 3.6 bytes a byte).

## Stage 8 — the Slint trial (the owner, 2026-12-21: "Now start the Slint migration")

A trial beside the Tauri app, not instead of it: `enigma-slint/` is a new
package with its own profile folder, so nothing of the Tauri Enigma changes.

- **What it is.** `engine.rs` has no window in it: the vault (`protasius`,
  same layout as the Tauri app: `pharos/state`, `pharos-img/…`,
  `pharos-tor/`), the running `pharos-node`, one entry for every code
  (`take_code`: pairing code, card, reply, Relay code), a picture read for its
  QR code. `window.rs` connects it to `ui/app.slint`: Slint on the main
  thread, the engine on tokio, results back through the event loop.
- **Licence.** Slint 1.19 is offered under GPL-3.0-only, a royalty-free
  licence (needs an "About Slint" notice) or a paid one. Pharos is AGPL-3.0;
  GPL-3.0 and AGPL-3.0 code may be combined (section 13 of both), so we use
  the GPL and owe no notice or fee.
- **Measured on Linux (release build, virtual display).** The window is up
  35–55 ms after start; 32 MB of memory at the gate and 36 MB unlocked with
  the software renderer; the binary is 44 MB (arti, and Slint with its software and
  OpenGL renderers). It needs no WebKitGTK and no GTK: `libxkbcommon-x11` and
  fontconfig at run time. The same numbers for the Tauri app were not taken
  here, so "faster" is not yet a measured claim.
- **QR.** `pharos-qr` draws (moved from `relay/src/page.rs`; Relay's PNG is
  unchanged) and reads (`rqrr`, behind the `read` feature so Relay does not
  carry it). A screenshot of the trial's own pairing page reads back to the
  code; a 3000×4000 picture is shrunk first; two codes in one picture are
  refused. Saving and opening go through the system's file dialog (`rfd`),
  which could not be exercised on the virtual display — the functions behind
  it are tested.
- **Tests.** Slint's test backend (`i-slint-backend-testing`, pinned: its
  API is not declared stable) finds elements by their accessible names and
  presses them, with no display. It needs element names compiled in, which
  `build.rs` does for debug builds only. This replaces vitest and the
  Playwright smoke run for the screens that move.
- **Android.** `cargo apk build -p enigma-slint --lib` gives an arm64 APK.
  Found on the way: JDK 21 needs Android build-tools 35 (34 fails in D8);
  SQLite has to be compiled in (`rusqlite` with `bundled`, as in the Tauri
  app). Not run: there is no phone or emulator here.
- **Not done, and what it will cost.**
  - *Camera.* Nothing in Slint. Desktop: a camera crate (`nokhwa`) feeding
    frames to `pharos_qr::read_grey`. Android: the camera through JNI, or the
    system's scanner by an intent. Two pieces of code, the Android one the
    harder; "from a picture" works on both meanwhile once Android has a file
    picker (also JNI).
  - *Windows.* Not built.
  - *The guards.* Wipe after wrong passphrases, panic code, idle lock,
    notifications, EN/PL (Slint has `@tr` with bundled translations), the
    Orbitron face, pasting a picture: Stage 9.
- **Third-party notices.** `scripts/third_party.mjs` reads `cargo metadata`,
  which resolves features for the whole workspace at once; with
  `enigma-slint` in it, Relay's list gained the picture-reading crates
  (622 → 638) although a `-p relay` build does not compile them. The lists
  are now a superset, not exact.
- **Pictures (the owner: "allow to send very small images").** The engine
  already carried them (192 KiB, whole, PNG/JPEG/WebP); the trial window now
  sends and shows them. Shrinking follows `enigma/src/friends/shrink.ts`
  (quality down, then size) with two differences: the result is a JPEG, not
  a WebP (the Rust encoder for WebP is lossless only, so far larger), and a
  picture is *always* encoded anew — the Tauri window sends a small file as
  it is, EXIF and all; here a test plants a place name in a JPEG and checks
  it is gone. A friend's picture is decoded with bounds on its claimed size,
  shown at 1024 pixels at most, kept decoded until lock. Not driven in the
  window: the file dialog itself.

## Relay: a status view for its owner (the owner, 2026-12-21: "Add a status view in Enigma for my own Relay")

- **Who may ask.** The Relay code is public (it is on the Relay's page), so
  it cannot be the key. `relay owner` prints a second code with a 32-byte
  token. The token is derived from the master key and a number in the config
  (`owner_code`), so the Relay stores nothing new, and raising the number
  cancels a leaked code.
- **What it says.** Totals only (mailboxes, messages, bytes, the oldest
  message's age, records, pairing replies, database size, free disk, disk
  encryption, version, uptime). Nothing per mailbox: a stolen code must not
  turn the Relay into a view of who talks to whom.
- **Read-only.** No restart, no settings from Enigma: a request that changes
  the server would make the token worth far more than a look.
- **Hidden.** A wrong or missing token gets 404, as for a path that does not
  exist; all tries share one rate-limit counter.
- **In Enigma** the key is kept in the vault under `pharos/relay-owner`, not
  in the engine's state: the state's format did not have to change again.
  It is used only with the Relay it came for and dropped when the Relay
  changes.
- **Checked:** Relay's API test, an engine test against a real Relay on
  loopback, the window's component tests, and the real `relay` binary by
  hand (owner code printed, status read with it, 404 without it and after
  `owner_code` was raised). **Not checked:** in a real Tauri window, and
  over Tor.
- **In the Slint trial** (the owner: "Add the Relay status screen to the
  Slint trial"): a "Relay" page — which Relay, a field for its code, its
  owner's code or its address, "From a picture…", "Stop using it", and the
  status lines. The owner's code leaves the field once taken. `--demo` runs a
  real Relay in the process and prints its two codes, so the page can be
  tried without Tor; that is why `enigma-slint` depends on the `relay`
  crate on desktop (not on Android). English only, like the rest of the trial.
- **The Relay's code as a QR picture** (the owner: "The relay should display
  a qr code as image"; read as: on the trial's Relay screen — Relay's own
  page and `relay code --png` already had one). What is drawn is always the
  public code, rebuilt from the address in use; the owner's code is never
  shown again after it is taken. The name in the code is the one the Relay
  was given with (kept in the vault under `pharos/relay-name`); a Relay
  given by bare address, or before this change, shows as "Relay". The name
  is a label only: the address in the code is what counts.

- **Android file picker (8.12).** "Picture…" and "From a picture…" now work
  on Android through the system's own picker (`ACTION_OPEN_DOCUMENT`, type
  `image/*`). Native code cannot receive an activity's result, so the app's
  activity is now `MainActivity.java`, a `NativeActivity` with two additions:
  `pickPicture()` and `onActivityResult`, which reads the chosen picture
  into memory (32 MiB limit, as on desktop) and calls into Rust
  (`src/android.rs`, bound with `RegisterNatives`, since Android does not
  look up native methods in a library that `NativeActivity` loaded).
  - No permission is added: the picker runs in the system's process and
    grants this one picture. Nothing is written to storage; the bytes go
    through `fit_picture`, which encodes them anew (no camera metadata).
  - cargo-apk cannot package Java, so `android/build-apk.sh` runs it, then
    compiles the class (javac, d8), adds `classes.dex` to the APK cargo-apk
    left unaligned, aligns and signs. The manifest says `hasCode` and names
    `.MainActivity`, so an APK from `cargo apk` alone does not start.
  - A Fragment loaded from memory (the way Slint loads its own Java) was
    the alternative with no build step; refused because Android re-creates
    fragments by class name after it kills a background app, and would not
    find a class that is not in the APK.
  - Checked here: it compiles, the APK holds the class and the manifest
    names it. NOT checked: running it — this machine has no phone and
    cannot run an emulator. "Save as PNG…" on Android is still missing.
