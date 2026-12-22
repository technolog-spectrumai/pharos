# Pharos — history

How the project got to where it is, read from the git log and the engineering
journal ([work.md](work.md)).

A note on the source. This copy of the repository is a shallow clone: it
holds the last 77 commits, from 2026-10-22 to 2026-12-22. The journal records
that Pharos was forked with 1,049 commits of history; what came before
2026-10-22 is in the full repository and is not described here.

## At a glance

| When | What happened | Commits |
|---|---|---|
| 22–31 Oct 2026 | Before Pharos: work inside Belisario on the messenger that Pharos was later forked from | 32 |
| 5 Nov 2026 | Pharos planned, forked, cut down and built through its first release in one day | 23 |
| 6 Nov 2026 | Polish: Groups dialogs, phone layout, the server renamed to Relay, wipe after wrong passphrases; versions 0.1.1 to 0.1.4 | 11 |
| 21–22 Dec 2026 | Post-quantum keys, pairing by a short code, key changes twice a week, the Slint trial, the Relay's status, Android file picker | 11 |

## The names

The names changed twice, and old commits use the old ones.

| Today | Earlier name | Changed |
|---|---|---|
| **Vesper** — the full messenger in Belisario that Pharos was forked from | Enigma | 5 Nov 2026 |
| **Enigma** — the Pharos client | Nautes | 5 Nov 2026 |
| **Relay** — the Pharos server | Proteus | 6 Nov 2026 |
| **Enigma27** — the Android app's name | Enigma | 21 Dec 2026 |

So "Enigma" in a commit from October means today's Vesper. Two values in the
Relay still carry the name Proteus on purpose (its key derivation labels and
its onion's keystore name), because existing data depends on them.

## 1. Before Pharos (22–31 October 2026)

These commits come from Belisario, a repository of several apps that shared
code. They are in Pharos's history because the fork kept the history of the
paths it took.

- **Trimming the messenger.** The text and SVG editors, dead map links and
  local file encryption with its key ring were removed from the app
  (`8a1f266`, `d646ebb`, `3e77a00`, `7e49469`).
- **Shared calendar code** (`calendula`) was added and used in the meeting
  and poll forms (`0d4c2f4`, `8f4e9f6`).
- **Ferrozine** (24 Oct) — a new crate: a transport with MLS sealing
  (`b2beaf8`). The messenger's file transfer, call keys and rooms were moved
  onto it the same day, followed by fixes from an independent review and
  one-time tickets (a link or QR code as the authorization) (`ded00b1`,
  `942bbd0`, `a0798f2`, `858008c`, `ffd457c`). Ferrozine's MLS layer, rotor,
  is what seals Pharos messages today.
- **Build and storage housekeeping** (29–31 Oct): flaky tests fixed, an
  Android build without OpenSSL, storage crates taken from another
  repository (`6d51f9c`, `46605c2`, `178c10a`).

Most of what these commits touched (calls, file transfer, calendar, other
apps) was cut when Pharos was forked.

## 2. Pharos is made (5 November 2026)

The owner's request: a new project for short messages over Tor, forked from
the messenger with its history and cut down to that one purpose, with a slim
server that runs on a Raspberry Pi.

- **The plan** (`0447851`): stages 0 to 6. Four design choices were fixed:
  pair once out of band by QR code or text; find each other afterwards
  through onion addresses derived from the shared secret; a directory on the
  server; the server as an always-on mailbox.
- **The server is optional** (`33e9969`): the client must work friend to
  friend without it. This shaped everything after: every feature has a
  "without" and a "with" mode, and tests cover both.
- **Stage 1 — fork and cut** (`d148011`, `7b01b5e`): a new layout, then
  everything that is not short messaging over Tor removed — the other
  transport, calls, file transfer, calendar, editions.
- **Stage 2 — shared crates** (`be2ac28`): `pharos-wire`, `pharos-seal`,
  `pharos-rendezvous`, `pharos-id`, `pharos-tor`.
- **Stage 3 — the server** (`77147d7`): an onion-only mailbox, directory and
  pairing drop-off, with everything at rest sealed under a master key and a
  check for disk encryption.
- **Stage 4 — the client** (`21b1f53`, `40d52ff`): `pharos-node`, the engine
  without a window, tested end to end against a real server; then the
  Friends tab on top of it.
- **Stages 5 and 6** (`038cc37`): the threat model, the protocol document,
  hostile-input tests, release workflows and the server's `.deb`.
- **The renames** (`ee10fa9`): the original messenger became Vesper and this
  client became Enigma. A new logo and phone layout followed (`ecf2f15`,
  `5113cb1`).
- **The server's page and code** (`249d9af`): its code as a QR picture and
  text, on a page readable in Tor Browser, so that connecting Enigma to it is
  a scan or a paste.
- **Small pictures** (`0a424d2`): one picture, whole, in one message.
- **Android** (`8aeda1c`, `22a5775`): an Android project, with no microphone
  permission.

## 3. Polish and versions 0.1.1–0.1.4 (6 November 2026)

- **Groups** (Vesper's rooms, the second tab): the side panel was replaced
  with dialogs (`f256a6e`, `1fe1982`, `4524ba1`).
- **Privacy HP**, Vesper's meter of privacy cost, was corrected: hourly
  charges that were never applied now are (`b1fbae3`). The plan since then
  is to remove it.
- **Proteus became Relay** (`f9ed665`).
- **Phone layout** made more comfortable (`f68d6ad`, `47e72aa`).
- **Wipe after wrong passphrases** (`c3671f3`): an opt-in setting that
  erases everything after a chosen number of wrong passphrases in a row.

Then the repository was quiet for six weeks.

## 4. Post-quantum and Slint (21–22 December 2026)

The work restarted from a review of what Vesper had gained in the meantime
and could be brought over, under one firm rule from the owner: Enigma stays
messaging only, always over Tor — no voice, video or calls.

- **Enigma27** (`4f607e4`): the Android app and its APK got their own name.
- **Post-quantum keys** (`534e1c1`): the MLS suite became X-Wing (ML-KEM-768
  + X25519), taken from Vesper. Keys grew several times over, so a contact
  card no longer fits in a QR code.
- **Pairing version 2** (`9f6bded`): the answer to that. The QR code now
  holds a short code, and the full cards cross a one-time pairing onion.
  Friends paired before the change have to pair again.
- **Key changes twice a week** (`99bdc27`): the two friends take turns, so
  each device's own key is replaced weekly.
- **Enigma on Slint** (`f12b433`, `502e428`): a trial of a native window in
  place of the web view, to be faster and lighter, with the QR code moved
  into a shared crate that can also read a code from a picture. An Android
  build followed.
- **Pictures in the Slint trial** (`20f1c39`): any picture is shrunk to fit
  and encoded anew, which drops camera metadata.
- **The Relay's status for its owner** (`7578676`, `9d2f32b`, `9d4b8b1`): a
  second code, for the owner only, lets their Enigma show how full the Relay
  is — totals only, read-only. Both builds show it; the Slint one also shows
  the Relay's public code as a QR picture.
- **A file picker on Android** (`917112e`): the Slint trial can choose a
  picture on a phone, through the system's picker and without any
  permission.

## Where it stands

Built and tested here: the engine, the Relay, the Tauri client, and the
Slint trial on Linux. Built but not yet run on a device: the Slint Android
APK. Not yet done: a run over the real Tor network since the post-quantum
change, the rest of the Slint screens (Groups, settings, Polish, locks),
QR scanning by camera, and Windows. The plan for these is in
[todo.md](todo.md); what Pharos is and how to use it is in
[pharos.md](pharos.md).
