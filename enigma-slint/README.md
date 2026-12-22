# Enigma on Slint — the trial

The same Enigma engine (`pharos-node` over Tor, state sealed in a
`protasius` vault) behind a window drawn by [Slint](https://slint.dev)
instead of a web view. It is Stage 8 of [todo.md](../todo.md): a trial to
decide whether Enigma moves to Slint. It keeps its own profile folder and
does not touch the Tauri Enigma's.

It has: set up or unlock, the friends list, one conversation, and "Add a
friend" — your pairing code as a QR code (shown, saved as a PNG), a friend's
code pasted or read from a picture (PNG, JPEG, WebP) — and small pictures
in a conversation: "Picture…" takes a file, shrinks it to at most 192 KiB
(the protocol's limit) and sends it whole. A picture is always encoded anew,
so what a camera writes beside the pixels (place, time, device) is not sent.

"Relay" (beside "Lock") is where you give Enigma your Relay — its code, its
owner's code or its address, typed, pasted or from a picture — and, with the
owner's code (`relay owner` on the Relay), see how full it is. The screen
also shows your Relay's code as a QR picture, to scan with another device or
save as a PNG; that is always the public code, never the owner's.

It does not have yet: QR by camera, pasting a picture, Polish, idle lock,
the panic code, the wipe after wrong passphrases. Do not keep anything in it that matters.

## Run

```sh
cargo run -p enigma-slint --release -- --demo     # no Tor: a friend "Ada" in the same process answers (ask her for a "picture"); a demo Relay's two codes are printed in the terminal
cargo run -p enigma-slint --release               # over Tor
cargo run -p enigma-slint --release -- --data DIR # keep the profile in DIR
```

On Linux it needs `libxkbcommon-x11` and fontconfig at run time, nothing of
GTK or WebKit.

## Test

```sh
cargo test -p enigma-slint
```

No display is needed: the window tests use Slint's test backend.

## Android

With the Android SDK (platform 34, build-tools 35 for JDK 21), an NDK,
`rustup target add aarch64-linux-android` and `cargo install cargo-apk`:

```sh
cd enigma-slint
ANDROID_HOME=… ANDROID_NDK_ROOT=… android/build-apk.sh             # debug APK
CARGO_APK_RELEASE_KEYSTORE=… CARGO_APK_RELEASE_KEYSTORE_PASSWORD=… \
ANDROID_HOME=… ANDROID_NDK_ROOT=… android/build-apk.sh --release   # release APK
```

Use the script, not `cargo apk build` alone: the app's activity is a small
Java class (`android/java`, the system's file picker), which the script
compiles and adds to the APK. An APK from `cargo apk` alone lacks it and
does not start.

The APK installs beside Enigma27 under its own name ("Enigma27 Slint
trial", `com.spectrumaipl.enigma.slinttrial`). "Picture…" and "From a
picture…" open the system's file picker; no permission is asked for, and
the chosen picture is read into memory only. "Save as PNG…" does nothing
on Android yet.

## Licence

AGPL-3.0, like the rest of Pharos. Slint is used under GPL-3.0-only.
