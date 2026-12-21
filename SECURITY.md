# Pharos — threat model

Pharos sends short text messages between friends who paired in person (or
over a channel they trust), over Tor, end-to-end encrypted with MLS. Relay,
an optional server a friend runs (often on a Raspberry Pi), keeps messages for
friends who are offline and helps friends find each other again.

## What we protect

| Asset | Protected by |
|---|---|
| Message contents | MLS (RFC 9420, Ferrozine's rotor) with a post-quantum hybrid key exchange (X-Wing: ML-KEM-768 + X25519), per friendship; padded to 512 / 2048 / 8192 bytes before encryption |
| Who talks to whom | Tor onion services on both ends; per-friendship rendezvous onions that change weekly; Relay sees random-looking ids |
| Friendship secrets, device key, history | The vault (protasius: Argon2id passphrase, XChaCha20-Poly1305), locked on idle |
| What Relay stores | End-to-end sealed by Enigma, then sealed again with Relay' master key; ids and tokens stored as keyed hashes |

## Who can learn what

**A network observer** (your ISP, a Wi-Fi operator) sees that you use Tor, and
how much. Not whom you talk to, not when a particular friend is online.

**Tor relays** see what any onion-service traffic shows: a guard sees you; no
relay sees both ends. Each friendship's onion changes every week
(`pharos-rendezvous`), so an onion seen this week cannot be linked to the next
by its address.

**A friend** learns what you send them, your name and device fingerprint, the
Relay address on your card, when you are online (their dials to your
rendezvous onion succeed or not), and your clock roughly (send times are
shown). They cannot see your other friends: each friendship has its own onion,
MLS group, mailbox and directory record.

**Your Relay' operator** (you, or a friend who runs it for you) sees, per
mailbox id: how many messages arrive, their padded size, when they arrive and
when they are fetched — that is, roughly when you are online, and how many
friends write to you (one mailbox per friendship). They do not see contents,
names, fingerprints or which mailbox belongs to which friend: ids and tokens
are HKDF outputs of the friendship secret. They can drop or delay messages
(the sender sees "left on Relay", never "delivered"), and they can refuse
service. They cannot forge messages (MLS) or pairings (signed cards).

**Someone who takes Relay' disk** gets the database: row counts and sizes.
Every value is sealed with `master.key`; ids and tokens are keyed hashes. With
the key too (on the same unencrypted SD card) they get what the operator
sees. Hence `relay check` and [relay/docs/disk-encryption.md](relay/docs/disk-encryption.md).

**Someone who takes your unlocked device** has everything; locked, they need
the passphrase (Argon2id). A panic code wipes the vault.

## A Relay' page and code

Anyone who has a Relay' onion address can open its page in Tor Browser and
use it: the address is its only access control, as it is for the API (friends
learn it from your contact card anyway). The page shows nothing the address
does not already give — the address itself, the name its operator chose, and
the same address as a QR code — and it is made once, at start, from those two
things, with no input from visitors. It runs no script and loads nothing from
elsewhere. A code passed on as a picture can be swapped for another Relay'
code; whoever hands it to you should be someone you trust, and the address
inside it is checked (a typo fails its checksum), not authenticated.

## A Relay's owner code and status

`relay owner` prints a code that lets one Enigma ask its Relay how full it
is. It is a secret, unlike the code on the page. What it opens is read-only
and holds totals only — how many mailboxes, messages and bytes wait, how old
the oldest is, disk space, whether the disk is encrypted — never an id or
anything per mailbox, so whoever steals the code learns how busy the Relay
is, not who uses it, and cannot change or stop it. The token travels only
inside the onion connection to that Relay; Enigma never sends it to another
Relay, and drops it when you change Relay. Without the right token the path
answers like one that does not exist, and guesses share one rate limit. A
stolen code is cancelled by raising `owner_code` in the config and
restarting; `owner_code: 0` removes the status altogether. The token is
derived from the Relay's master key, so whoever has that key has it too
(they already have everything). On your device the code sits in the vault;
`relay owner --png` writes its picture readable by you alone — delete it
once scanned.

## Pairing (D1)

A card is signed by the device key, expires after 7 days, and carries a
one-time token and a fresh MLS key package. The reply is signed, bound to the
card's fingerprint, and carries the MLS welcome, which opens only for that key
package. **Compare fingerprints** (six groups of four letters) in person or on
a call: a card passed through an untrusted channel could be swapped, and
signatures cannot tell you whose key it is. A reply left on Relay under the
card's token is taken once.

A card is too long for a QR code, so the QR is a **pairing code**: the device
key and a 16-byte secret, from which both sides derive an onion the owner
hosts while Enigma runs. The card and the reply cross that onion. Whoever
sees the code (a photograph of the screen) can, until it is used or a day has
passed: pair with you as themselves — you would see a friend you did not
expect, and the fingerprints would not match — and tell that your Enigma is
running, by dialling the onion. They can also host the onion themselves, but
cannot sign a card as your device, and the scanner refuses any other. A used
code is dead: the next one has a new secret and a new onion.

## Post-quantum

The MLS suite is `MLS_256_XWING_CHACHA20POLY1305_SHA256_Ed25519`. Its key
exchange holds while either X25519 or ML-KEM-768 does, so traffic recorded
today is not opened later by a quantum computer. Three things are not
post-quantum:

- **Signatures** (Ed25519: device keys, cards, MLS leaves). A future quantum
  attacker could forge them, but only in a live attack, not after the fact.
- **Tor itself.** Onion addresses and circuits use classical keys, so who
  talked to whom could be worked out later from recorded Tor traffic; what
  was said could not.
- **A friendship made before this suite.** It is kept with its history, marked
  "pair again", and nothing is sent in it until both sides have paired again.
  Rooms and invitations of the Groups tab from before it cannot be opened and
  are made anew.

## Limits and known gaps

- **Fetch timing.** Enigma fetches its mailboxes and retries its outbox every
  60 seconds while running, so Relay learns when you are online. A random
  schedule would blur it; it is not implemented.
- **Message count per mailbox** is visible to Relay (padding hides sizes, not counts). No cover traffic.
- **Out-of-order delivery.** MLS tolerates a small window of reordering; a
  message that arrives both directly and through Relay opens once and the
  copy is dropped.
- **No forward secrecy for the rendezvous derivation**: whoever learns a
  friendship secret can compute that friendship's past and future onions and
  mailbox ids (not past message keys, which MLS ratchets).
- **Key changes heal the message keys, not the addresses.** Twice a week a
  friendship's MLS keys change, the two taking turns, so each device's own
  key is replaced weekly: whoever copied a device's state once cannot read
  what is sealed after its next change. They still hold the friendship
  secret, which never changes (the next point), and the device key. A change
  completes only when both have been online; a friend who is away for a month
  holds it up for a month. The message keys of one earlier epoch are kept, up
  to half a week, for messages still on their way.
- **Saved state grew.** A friendship's MLS state is about 90 kB, twice that
  while a key change waits (27 kB under
  the earlier suite), and the whole state is sealed and saved on every change.
- **One device per identity.** No multi-device sync.
- **Groups** (the second tab) is Vesper's room chat over a captain relay; its
  model is Vesper's (`enigma/technology.md`), not this document's.
- **Privacy HP** (Vesper's meter of privacy cost) is still present; whether to keep it is decision PD9.

## Hostile input

Checked by tests: frames over 64 KiB are refused before allocation; malformed
envelopes, other wire versions and over-long texts are refused on decode;
non-zero padding is refused; a replayed or reflected MLS message does not
open; a frame that does not open ends the connection; cards that are expired,
tampered, for someone else or one's own are refused; Relay refuses wrong
tokens, full mailboxes, too many mailboxes, oversized bodies, bad ids,
rate-limited ids; a full disk fails the request and leaves the database
intact.

## Reporting

Write to the maintainers privately before publishing.
