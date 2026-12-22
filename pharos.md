# Pharos

Pharos ("a lighthouse in the dark") is a messenger for short messages between
friends. Every message travels over Tor, is encrypted end to end, and passes
through no company server.

It has two programs:

- **Enigma** — the app you write in. On Android it is called Enigma27.
- **Relay** — an optional small server you run yourself (a Raspberry Pi is
  enough). It keeps sealed messages for you while you are offline. Enigma
  works without it.

Pharos does text and small pictures only. It has no voice messages, video or
calls, and never will: that is a product decision, not a missing feature.

This document describes what Pharos does and how to use it. For the details:

| Document | What it holds |
|---|---|
| [PROTOCOL.md](PROTOCOL.md) | The wire format, derivations and the Relay's API |
| [SECURITY.md](SECURITY.md) | The threat model: who can learn what, and known gaps |
| [todo.md](todo.md) / [work.md](work.md) | The plan, and the engineering journal behind it |
| [pharos_history.md](pharos_history.md) | How the project got here |
| [relay/docs/raspberry-pi.md](relay/docs/raspberry-pi.md) | Installing a Relay on a Raspberry Pi |

## How it works

1. **Pair once.** You show a short code as a QR picture (or send it as
   text); your friend's Enigma takes it, and the two apps exchange their keys
   over Tor. You compare fingerprints. From then on you share a secret no one
   else has.
2. **Find each other.** From that secret each of you derives an onion address
   that changes every week, and hosts it while Enigma runs. Your friend
   derives the same address and dials it. Nothing is published anywhere.
3. **Write.** Messages (up to 1000 characters, or one small picture) are
   padded, sealed and delivered directly when you are both online. Otherwise
   they wait in your outbox — or in your friend's mailbox on their Relay, if
   they have one.

|  | Without a Relay | With a Relay |
|---|---|---|
| First contact | QR code or text | the same |
| Reaching a friend | directly, onion to onion | the same, first choice |
| Friend offline | the message waits on your device until you are both online | left in the friend's mailbox, fetched when they come online |
| Friend lost (new device) | pair again | found again through the Relay's directory |

## What protects you

| What | How |
|---|---|
| Message contents | MLS (RFC 9420) with a post-quantum hybrid key exchange (X-Wing: ML-KEM-768 + X25519). Messages are padded to fixed sizes before sealing |
| Who talks to whom | Tor onion services at both ends; a separate onion per friendship that changes weekly |
| Keys over time | A friendship's keys change twice a week, the two friends taking turns |
| Data on your device | A vault behind your passphrase (Argon2id, XChaCha20-Poly1305). The passphrase cannot be recovered |
| Data on a Relay | Sealed end to end by Enigma, then sealed again with the Relay's own key. The Relay holds no key that opens a message |
| Pictures | Encoded anew before sending, so camera metadata (place, time, device) is dropped |

The honest limits are in [SECURITY.md](SECURITY.md) under "Limits and known
gaps". The main ones: a Relay's operator can see when messages arrive and are
fetched (not what they say or who sent them), there is one device per
identity, and Pharos has had no outside security audit.

## Enigma

There are two builds of Enigma, with the same engine underneath
(`crates/pharos-node`) and the same protections:

| Build | Folder | State |
|---|---|---|
| Enigma (Tauri 2 + Vue 3) | [enigma/](enigma/) | The full app: Friends, Groups, settings, English and Polish, idle lock, panic code, optional wipe after wrong passphrases |
| Enigma on Slint | [enigma-slint/](enigma-slint/) | A trial of a native window, faster and lighter. It has the screens below and is meant to replace the Tauri build once it has the rest |

The screenshots below are from the Slint trial, taken in its demo mode
(`--demo`: no Tor, with a built-in friend "Ada" and a built-in Relay).

### Set up and unlock

The first start asks for a name and a passphrase. Later starts ask for the
passphrase only.

![Set up](docs/screens/slint/01-setup.png)

### Friends

Your name and fingerprint are at the top, your friends below. "direct only"
means the friend has no Relay: messages reach them when you are both online.

![Friends](docs/screens/slint/02-friends.png)

### A conversation

Text up to 1000 characters, and small pictures. A picture of any size is
shrunk to fit one message (192 KiB). Each of your messages shows whether it
is waiting, left on the friend's Relay, or delivered.

![A conversation](docs/screens/slint/03-conversation.png)

### Add a friend

Your pairing code is shown as a QR picture and as text. It works while Enigma
is open, until someone pairs with it or a day passes. Your friend's code can
be pasted or read from a picture of its QR code. The same field takes a
whole card, a reply, or a Relay's code.

![Add a friend](docs/screens/slint/04-add-friend.png)

### Your Relay

Without a Relay the screen offers one field: paste the Relay's code, its
owner's code or its onion address, or open a picture of its QR code.

![No Relay](docs/screens/slint/05-relay-none.png)

With a Relay, the screen shows its address and its public code as a QR
picture (for another device of yours). If you gave the **owner's code**, it
also shows the Relay's status: totals only — how many messages wait, how many
mailboxes exist, disk space, and whether the disk is encrypted.

![Your Relay and its status](docs/screens/slint/06-relay-status.png)

### On a narrow window or a phone

The list and the conversation take turns, with a back button.

![Phone width](docs/screens/slint/07-phone-conversation.png)

Older screenshots of the Tauri build are in [docs/screens/](docs/screens/).
Some were taken before the server was renamed and still say "Proteus".

### Running Enigma

```sh
npm ci
./run_dev.sh                              # the Tauri build, profile "default"
./run_dev.sh bob                          # a second profile, to pair with
cargo run -p enigma-slint -- --demo       # the Slint trial without Tor
cargo run -p enigma-slint                 # the Slint trial over Tor
```

### Android

| APK | How to build | Notes |
|---|---|---|
| Enigma27 (Tauri) | `cd enigma && npx tauri android build --apk --target aarch64` | See [README.md](README.md) for signing |
| Enigma27 Slint trial | `enigma-slint/android/build-apk.sh [--release]` | Installs beside Enigma27. Has a file picker for pictures; "Save as PNG…" is missing; never yet run on a phone |

## Relay

A Relay is one small program reachable only as a Tor onion service. It has
three jobs: a **mailbox** per friendship for messages that arrive while you
are offline, a sealed **directory** of where to find you, and a drop-off for
pairing replies.

### Install

Build the package (or take it from a release), then:

```sh
cargo deb -p relay                                         # amd64, on a PC
cargo deb -p relay --target aarch64-unknown-linux-gnu      # arm64, for a Raspberry Pi

sudo apt install ./relay_0.1.0-1_arm64.deb
sudo systemctl enable --now relay
```

Installing creates a `relay` user, `/etc/relay/config.yaml` and the master
key `/etc/relay/master.key`. Back the key up apart from the data. The full
guide, with disk encryption, is
[relay/docs/raspberry-pi.md](relay/docs/raspberry-pi.md).

### Commands

Every command takes `-c /etc/relay/config.yaml` and is run as the `relay`
user (`sudo -u relay relay …`).

| Command | What it does |
|---|---|
| `relay init` | Makes the master key and the data folder |
| `relay check` | Checks key permissions, disk encryption and the config |
| `relay serve` | Serves on an onion service (what the systemd unit runs) |
| `relay status` | Row counts and the onion address |
| `relay backup OUT` | A consistent copy of the database |
| `relay code [--png F]` | The public code for Enigma, as text and a QR code |
| `relay owner [--png F]` | The owner's code: your Enigma shows this Relay's status with it |

### Its two codes

| Code | Starts with | Who gets it | What it gives |
|---|---|---|---|
| Public code | `pharos-relay:` | Anyone who should use this Relay | The Relay's address and name |
| Owner's code | `pharos-owner:` | You only | The same, plus read-only access to the status totals |

The public code is also on the Relay's own page: open `http://<its onion>/`
in Tor Browser to see it as a QR picture and as text. The owner's code is
never shown there. To cancel owner's codes given out so far, raise
`owner_code` in the config and run `relay owner` again.

## What is in the repository

| Path | What |
|---|---|
| `enigma/` | The Tauri client |
| `enigma-slint/` | The Slint trial, with its Android build |
| `relay/` | The server and its packaging |
| `crates/pharos-wire` | Envelope, padding, frames |
| `crates/pharos-seal` | A friendship's MLS group; sealed boxes |
| `crates/pharos-rendezvous` | Weekly onion keys, mailbox and directory ids |
| `crates/pharos-id` | Device key, fingerprint, cards and codes |
| `crates/pharos-tor` | Hosting and dialling onions (arti) |
| `crates/pharos-node` | The engine without a window, tested end to end |
| `crates/pharos-qr` | Drawing a QR code and reading one from a picture |
| `crates/{rotor,gervasius,protasius,ferrozine}` | From Vesper: MLS, crypto primitives, the vault |

## Tests

```sh
./tests.sh          # everything
./tests.sh rust     # the Rust suites
./tests.sh js       # the Tauri client's window tests
```

The Rust suites run the engine end to end on a network in memory, with and
without a Relay. A run over the real Tor network is a separate workflow
(`.github/workflows/real-tor.yml`), started by hand.

## What is not done

- The Slint build does not yet have Groups, settings, Polish, the idle lock,
  the panic code, notifications, or QR scanning by camera.
- The Slint Android APK has not been run on a phone.
- Windows builds of the Slint trial have not been made.
- The pairing-by-code flow has not been run over the real Tor network since
  the post-quantum change.
- On a phone-width window the "Your Relay" screen cuts off the text beside
  the QR picture.

## Licence

AGPL-3.0. Slint is used under GPL-3.0-only. Third-party notices are in
`enigma/THIRD_PARTY.md`, `relay/THIRD_PARTY.md` and
`enigma-slint/THIRD_PARTY.md`.
