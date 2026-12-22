# Pharos — plan

Approved and built through Stage 6 (2026-11-05). Decisions (work.md): **D1** pair once out of band, **D2** rendezvous onions per friendship, **D5** a directory onion on Relay, **M3** Relay as the always-on mailbox. Short messages only, over Tor, sealed with Ferrozine's MLS. **Enigma works without Relay** (direct, friend to friend); Relay only makes it easier (offline delivery, finding each other again).

## Stage 0 — Approval
- [x] 0.1 👤 Owner approves the plan ("approved, go on", 2026-11-05); PD9 (Privacy HP) still open

## Stage 1 — Fork and cut down: Vesper becomes Enigma, building on its own
- [x] 1.1 Import Vesper's history (`apps/vesper`) and the shared code it needs (Ferrozine, rotor, gervasius, petalite, calendula, scripts) into this repository
- [x] 1.2 New layout: `enigma/` (the app), `relay/` (the server), `crates/` (shared), one root Cargo workspace, paths fixed
- [x] 1.3 Cut what is not short messaging over Tor: iroh transport, DHT, calls, file transfer, calendar, editions, everything in `limbo/`
- [x] 1.4 Rename Vesper to Enigma (identifier, words EN/PL, icons) and make it build and pass its remaining tests
- [x] 1.5 Test and build scripts for this repository (`tests.sh`, `run_dev.sh`), and a CI workflow

## Stage 2 — Shared core crates
- [x] 2.1 `pharos-wire`: the message envelope, framing and version, from Vesper's Tor framing
- [x] 2.2 `pharos-seal`: Ferrozine's MLS sealing (rotor) without iroh, for 1:1 friendships and small groups
- [x] 2.3 `pharos-tor`: arti hosting and dialing of onion services, from Vesper's `p2p_tor.rs`, with timeouts and size caps
- [x] 2.4 `pharos-rendezvous`: deriving a friendship's rotating onion key from its shared secret and the week (D2), with test vectors
- [x] 2.5 Identity: a device's long-term key, its fingerprint and its contact card (QR / text)

## Stage 3 — Relay, the server on a Raspberry Pi
- [x] 3.1 A slim axum service reachable only as an onion service through arti (no clearnet port)
- [x] 3.2 Mailbox (M3): keep sealed messages for an offline friend until fetched and acknowledged, with expiry and quotas
- [x] 3.3 Directory (D5): signed, sealed "where to find me" records only friends can open, with expiry
- [x] 3.4 Access: capability tokens per mailbox and record, rate limits, size caps, fixed-size padding
- [x] 3.5 Storage: one SQLite file, small and crash-safe, with a backup command
- [x] 3.7 At rest, as in Zirkel: a `master.key` (0600) seals every stored blob, token and record with XChaCha20-Poly1305 under a per-row label; `relay check` says whether the data folder is on an encrypted disk; a LUKS guide for the Pi
- [x] 3.8 Its page: `http://<onion>/` in Tor Browser shows its code (`pharos-relay:…`) as a QR image and as text, to download; `relay code` prints it on the Pi; Enigma connects with it (scan or paste)
- [x] 3.6 Raspberry Pi: aarch64 build, systemd unit, memory and SD-card budget, install guide

- [x] 3.9 The owner's code (`relay owner`) and a read-only status, totals only, for the owner's Enigma (2026-12-21); shown in Enigma under You and your Relay

## Stage 4 — Enigma, the client
- [x] 4.1 The cut-down window: friends, conversation, compose a short message, settings
- [x] 4.2 Pairing (D1): exchange contact cards by QR or text, verify the fingerprint, set up the friendship's secret and Relay address
- [x] 4.3 Friendship (D2): host this week's rendezvous onion per friend and dial theirs; deliver directly when both are online
- [x] 4.4 Offline without Relay: an undelivered message waits in a local outbox and is retried while both are online; with Relay (M3) it is left in the friend's mailbox instead and fetched on their start and on a schedule
- [x] 4.5 Directory (D5), only with Relay: publish your current reachability and look friends up there when the rendezvous fails; without it, a lost friend is paired again (D1)
- [x] 4.6 Local state encrypted at rest behind a passphrase (Vesper's vault), and desktop notifications

## Stage 5 — Security and tests
- [x] 5.1 Threat model and metadata: what Relay, Tor and a friend can learn; padding and fetch schedules
- [x] 5.2 Tests: unit, protocol vectors, Relay with an in-memory transport, Enigma vitest, and end-to-end runs over real Tor both with and without Relay
- [x] 5.3 Hostile inputs: oversized and malformed frames, replay, token abuse, a full disk

## Stage 11 — Protocol v2: post-quantum (2026-12-21; Stages 7–10 are in work.md)
- [x] 11.1 The MLS suite is X-Wing (ML-KEM-768 + X25519), from Vesper's rotor_core; material of the old suite is refused by name
- [x] 11.2 Sizes measured: a card 712 → 4,504 characters, a reply 1,698 → 9,129; messages and padding unchanged. Neither fits a QR code any more
- [x] 11.3 Pairing version 2: the QR is a short code (92 characters); the card and the reply cross a one-time pairing onion; the whole card stays as text
- [x] 11.4 Saved state format 3; a friendship from before is kept, marked "pair again", and replaced when the two pair again
- [x] 11.5 Groups: invitation format 2 and redemption version 2, an older invitation says to ask for a new one
- [x] 11.6 Key changes: twice a week, in turns (each side's own key weekly); prepared, sent as a message, taken into use when the friend is seen to have it; saved state format 4
- [ ] 11.7 A run over real Tor (`real-tor.yml`, by hand): pairing by code depends on how fast a new onion becomes reachable

## Stage 8 — Enigma on Slint: the trial (2026-12-21)
- [x] 8.1 `enigma-slint`: the same engine and vault behind a Slint window — set up or unlock, friends, one conversation, Add a friend; `--demo` runs it without Tor
- [x] 8.2 `pharos-qr`: the QR drawing out of Relay into a shared crate, and reading a code from a PNG, JPEG or WebP picture
- [x] 8.3 The pairing code shown as a QR code and saved as a PNG; a friend's code pasted or taken from a picture
- [x] 8.4 Tests with no display: the engine layer on a network in memory, and the window through Slint's test backend
- [x] 8.5 Linux: runs (software and OpenGL renderers), measured. Android: an arm64 APK builds
- [x] 8.9 Small pictures in a conversation: a file is shrunk to the 192 KiB limit, encoded anew (no camera metadata), sent whole and shown
- [x] 8.10 "Your Relay": use a Relay by its code, its owner's code or its address (typed or from a picture), stop using it, and its status with the owner's code
- [x] 8.11 "Your Relay" shows the Relay's public code as a QR picture, to copy or save as a PNG
- [x] 8.12 Android: "Picture…" and "From a picture…" open the system's file picker (a small Java activity; no permission). Built, not yet run on a phone
- [ ] 8.6 On a phone: install the APK and try it (keyboard, Tor start, back button, the file picker) — needs the owner's phone
- [ ] 8.7 Windows: not built or run yet
- [ ] 8.8 QR by camera: not started (desktop and Android need different code; see work.md)

## Stage 6 — Release
- [x] 6.1 PROTOCOL.md, README, technology.md, THIRD_PARTY.md
- [x] 6.2 Packages: Enigma for Linux and Windows (Android later), Relay as an aarch64 binary and a .deb for Raspberry Pi OS — Relay .deb built and install-tested here; Enigma bundles come from release.yml (not yet run)
