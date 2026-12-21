# Pharos protocol, version 1

What two Enigma say to each other and to Relay. The reference is the code:
`crates/pharos-wire`, `pharos-seal`, `pharos-rendezvous`, `pharos-id`,
`pharos-node`, and `relay/src/api.rs`. Test vectors are in
`pharos-rendezvous` (`test_vectors`).

## 1. Identity

- **Device key**: Ed25519. **Fingerprint**: the first 16 bytes of SHA-256 over
  the 32-byte public key. Shown as the first 24 base32 characters in six
  groups of four. The MLS identity is the fingerprint in lower-case hex.

## 2. Pairing (D1)

Pairing is version 2 since the post-quantum MLS suite (§4): a card carries an
X-Wing key package, about 2.6 kB, and is about 4,500 characters as text; a
reply, with its welcome, about 9,100. Neither fits a QR code (at most 4,296
characters, far fewer for a code a phone reads comfortably), so the QR is a
short **pairing code** and the card and reply travel over Tor. Cards, replies
and codes of version 1 are refused by version ("made by an older Enigma").

**Pairing code** (`pharos-pair:` + base32 of postcard; 92 characters):

```
PairCode { v: u8 = 2, device: [u8; 32], secret: [u8; 16] }
```

The code's owner hosts a **pairing onion** while Enigma runs: its ed25519
seed is HKDF-SHA256(salt `pharos/pairing/v2`, IKM `secret`, info `onion` ‖
`device`), 32 bytes. The scanner derives the same address and dials it,
retrying for up to two minutes (a newly hosted onion takes a while to become
reachable). On that stream, in frames (§4):

| Frame | From | Contents |
|---|---|---|
| 1 | scanner | the bytes `pharos/pair/2` |
| 2 | owner | postcard(`ContactCard`), made for this connection |
| 3 | scanner | postcard(`PairReply`) |
| 4 | owner | `0x01` (taken), or `0x00` ‖ a reason |

The scanner checks the card's signature and that `card.body.device` is the
code's `device`: the onion's key proves nothing, since anyone holding the
code can derive it. It keeps the friend only after frame 4 says taken. A code
is not signed and carries no time: it works until someone has paired with it
or 24 hours have passed, then its onion is dropped and the next code has a
new secret. The owner serves at most 4 pairing streams at once.

The whole card and reply remain, as text, for pairing with someone who is not
online at the same time.

**Card** (`pharos-card:` + base32, no padding, case and whitespace ignored, of
the postcard encoding of):

```
ContactCard { body: CardBody, sig: [u8; 64] }
CardBody { v: u8 = 2, name: String (1–64 chars), device: [u8; 32],
           key_package: Vec<u8> (MLS KeyPackage message), relay: Option<String> (onion),
           pairing_token: [u8; 16], issued_secs: u64 }
```

`sig` is Ed25519 by `device` over postcard(`body`). A card is refused if older
than 7 days or more than an hour in the future.

**Reply** (`pharos-reply:` + base32 of postcard):

```
PairReply { body: ReplyBody, sig: [u8; 64] }
ReplyBody { card: ContactCard (the scanner's; key_package empty, token zero),
            to_fingerprint: [u8; 16], welcome: Vec<u8> (MLS Welcome) }
```

`sig` is by `body.card.body.device` over postcard(`body`); `to_fingerprint`
must be the receiver's. The scanner creates an MLS group, adds the card's key
package, and sends the welcome. If the card names a Relay, the reply is
`PUT /v1/pairing/{hex(pairing_token)}` there; otherwise it is returned, to be
sent back as text.

**Friendship secret**: right after the group is formed, both take the MLS
exporter secret with label `pharos/friendship/v1`, empty context, 32 bytes,
and keep it for the friendship's life.

## 3. Derivations (D2)

HKDF-SHA256, salt `pharos/rendezvous/v1`, IKM the friendship secret, `info` the
concatenation below (`fp` 16 bytes; `week` u64 big-endian; `week =
floor(unix_seconds / 604800)`):

| Output | info | Length |
|---|---|---|
| rendezvous seed of host `fp` | `onion` ‖ fp ‖ week | 32 |
| mailbox id of owner `fp` | `mailbox-id` ‖ fp | 32 |
| mailbox token | `mailbox-token` ‖ fp | 32 |
| directory id | `directory-id` ‖ fp ‖ week | 32 |
| directory key | `directory-key` ‖ fp | 32 |
| directory token | `directory-token` ‖ fp | 32 |

The rendezvous seed is an Ed25519 secret key. Its onion is the Tor v3 address
of its public key: base32(pk ‖ SHA3-256(".onion checksum" ‖ pk ‖ 0x03)[..2] ‖
0x03), lower case, `.onion`. The host serves it on virtual port 80. A dialer
tries this week, then last week, then next week.

## 4. Messages

**Envelope** (postcard):

```
Envelope { v: u8 = 1, id: [u8; 16] (random), sent_ms: u64, body: Body }
Body = Text(String) | Ack(Vec<[u8; 16]>) | Mls(Vec<u8>) | Ping | Image { mime: String, data: Vec<u8> }
```

Text is trimmed, 1–1000 Unicode scalar values; refused on decode otherwise.
An image is WebP, JPEG or PNG (its first bytes must match its `mime`), at most
192 KiB, sent whole in one message; anything else is refused on decode.

**Padding**, before encryption: `len: u32 BE ‖ bytes ‖ zeros` to 512, 2048 or
8192 bytes, or a multiple of 32768 beyond; non-zero padding is refused.

**Sealing**: an MLS application message in the friendship's group, OpenMLS
0.7 on the libcrux provider, ciphersuite
`MLS_256_XWING_CHACHA20POLY1305_SHA256_Ed25519` (`0x004D`): the key exchange
is X-Wing (ML-KEM-768 + X25519), secure while either holds; ChaCha20-Poly1305;
SHA-256; Ed25519 signatures (not post-quantum). Key packages, welcomes and
saved groups of another suite are refused by name. A sealed message is the
same size as under the earlier suite (`0x0001`); only key packages and
welcomes grew (279 → 2,649 and 785 → 5,429 bytes).

**Key changes.** Twice a week (every 302,400 s since the last change, or
since pairing) the friendship's MLS group moves to a new epoch by a commit
with an update path and nothing else. The two take turns, so no two changes
are made at once and each side's own leaf key is replaced weekly: in epoch
`e` (1 after pairing) the turn is the lower fingerprint's when `e` is odd,
the higher's when even.

1. The side whose turn it is prepares the commit on a copy of its state and
   stays in epoch `e`. It sends `Body::Mls(commit)` as an ordinary sealed
   envelope in epoch `e`, first in every direct session and once into the
   friend's Relay mailbox, until step 3.
2. The receiver takes it only if it is the sender's turn, the epoch moves by
   exactly one and the members are unchanged; it then writes in `e + 1`. It
   acknowledges the envelope either way. A copy that comes again changes
   nothing.
3. When anything from the friend opens in `e + 1`, the sender takes its
   prepared state into use. If instead the envelope is acknowledged in epoch
   `e`, the change was refused: it is dropped and due again in half a week.

Both sides keep the message keys of one earlier epoch, so what was sealed in
`e` and waits in a mailbox still opens after the change. The friendship secret
(§2) and everything derived from it (§3) do not change.

**Frames** on a stream: `len: u32 BE ‖ bytes`, at most 262144 bytes (room for a sealed image).

**Direct session**: the dialer connects to the friend's rendezvous onion and
sends frames. For each frame that opens to a Text, the host answers with one
frame: a sealed `Ack([id])`. A frame that does not open ends the session. An
idle session closes after 120 s.

## 5. Relay (M3, D5)

HTTP/1.1 over its onion. Ids and tokens are lower-case hex; a token goes in
`Authorization: Bearer`.

| Method and path | Auth | Body → answer |
|---|---|---|
| `GET /v1/health` | – | `{"ok":true,"service":"relay","version":…}` |
| `PUT /v1/mailbox/{id}` | token | sealed message → 201 `{"seq":n}`; the first PUT sets the token |
| `GET /v1/mailbox/{id}?after=n` | token | → `{"messages":[{"seq":n,"blob":base64}]}`, ≤ 100 |
| `POST /v1/mailbox/{id}/ack?upto=n` | token | → `{"removed":k}` |
| `PUT /v1/record/{id}` | token | sealed record → 204; the first PUT sets the token |
| `GET /v1/record/{id}` | – | → the record, or 404 |
| `PUT /v1/pairing/{token}` | – | reply → 201, or 409 if used |
| `GET /v1/pairing/{token}` | – | → the reply once, then 404 |
| `GET /v1/owner/status` | owner token | → the status below; without the right token 404, like any path that does not exist |

Errors: 400 bad id, 401 no token, 403 wrong token, 404, 409, 413 too large,
429 rate limited, 507 full. Defaults: messages ≤ 256 KiB, 500 and 8 MiB per mailbox,
kept 14 days; records ≤ 2 KiB, 15 days; pairing replies ≤ 48 KiB, 7 days; 60
requests per minute per id.

A sender leaves messages for friend `F` in the mailbox `mailbox id(F)` on F's
Relay; F fetches it, opens each blob as a friendship message, acknowledges
to Relay up to the last seq, and owes the sender an `Ack`.

**Its page and its code.** On its onion, outside `/v1/`, Relay serves a
static page for people (no JavaScript, no SVG, `Content-Security-Policy:
default-src 'none'; img-src 'self'; style-src 'unsafe-inline'`): `/` in
English, `/pl` in Polish, `/relay-qr.png` (the code as a QR image) and
`/relay.txt` (the code as text). `relay code` prints the same code and QR
in a terminal. The **Relay code** is `pharos-relay:` + base32 (no padding,
prefix and payload in any case) of the postcard encoding of

```
RelayCode { v: u8 = 1, onion: [u8; 32] (the onion's ed25519 identity key), name: String (1–64 chars) }
```

The address is derived from `onion` (§3), so a code cannot carry a mistyped
one. Enigma also takes a bare v3 address; it checks its checksum and version.

**The owner's code and the status.** `relay owner`, on the machine itself,
prints a second code, for the Enigma of whoever runs the Relay:
`pharos-owner:` + base32 of the postcard encoding of

```
OwnerCode { v: u8 = 1, onion: [u8; 32], name: String, token: [u8; 32] }
```

Enigma takes it wherever it takes a Relay code: it uses that Relay and keeps
the token (in its vault, beside its state). The token is
`BLAKE3-keyed(BLAKE3-derive-key("pharos relay owner token v1", master key), owner_code as u32 LE)`,
where `owner_code` is a number in the Relay's config (default 1): nothing is
stored for it, raising the number cancels the codes given out before, and 0
turns the status off. With the token, `GET /v1/owner/status` answers

```
{ "name", "version", "up_secs",
  "mailboxes", "messages", "message_bytes", "oldest_message_secs" (null when none wait),
  "records", "pairings", "max_mailboxes", "message_ttl_days",
  "database_bytes", "disk_free_bytes" (null if unknown), "disk_encrypted" }
```

Totals only: no id, no token, nothing per mailbox. It is read-only; there is
no request that changes a Relay from outside. All tries share one rate-limit
counter (`requests_per_minute`).

**Directory record**: XChaCha20-Poly1305 under the directory key, associated
data `pharos/directory/v1`, nonce (24 bytes) ‖ ciphertext, of the JSON
`{"relay": onion | null, "at": unix_seconds}`. The owner files it under
`directory id(owner, week)` and `week + 1` on its current and previous
Relay addresses. A friend reads this week's, then last week's.
