#!/usr/bin/env bash
# Builds the trial's Android APK: `cargo apk` for the Rust library and the
# manifest, then the Java activity (android/java) compiled and added, because
# cargo-apk cannot package Java.
#
#   ANDROID_HOME=… ANDROID_NDK_ROOT=… android/build-apk.sh [--release] [OUT.apk]
#
# A release build needs a keystore, given the way cargo-apk takes it:
#   CARGO_APK_RELEASE_KEYSTORE=…  CARGO_APK_RELEASE_KEYSTORE_PASSWORD=…
# A debug build is signed with the SDK's debug key (~/.android/debug.keystore).
set -euo pipefail

profile=debug
flag=()
if [ "${1:-}" = "--release" ]; then
    profile=release
    flag=(--release)
    shift
fi

here="$(cd "$(dirname "$0")" && pwd)"
crate="$(dirname "$here")"
target="${CARGO_TARGET_DIR:-$(dirname "$crate")/target}"
out="${1:-$target/$profile/apk/enigma-slint.apk}"

: "${ANDROID_HOME:?set ANDROID_HOME to the Android SDK}"
tools="$(ls -d "$ANDROID_HOME"/build-tools/* | sort -V | tail -1)"
platform="$(ls -d "$ANDROID_HOME"/platforms/android-* | sort -V | tail -1)/android.jar"

if [ "$profile" = release ]; then
    keystore="${CARGO_APK_RELEASE_KEYSTORE:?a release build needs CARGO_APK_RELEASE_KEYSTORE}"
    : "${CARGO_APK_RELEASE_KEYSTORE_PASSWORD:?a release build needs CARGO_APK_RELEASE_KEYSTORE_PASSWORD}"
    export KEY_PASS="$CARGO_APK_RELEASE_KEYSTORE_PASSWORD"
else
    keystore="$HOME/.android/debug.keystore"
    export KEY_PASS=android
fi

(cd "$crate" && cargo apk build --lib "${flag[@]}")

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

# The Java activity, as classes.dex.
mkdir "$work/classes" "$work/dex"
find "$here/java" -name '*.java' >"$work/sources"
javac -nowarn -Xlint:-options -source 8 -target 8 -bootclasspath "$platform" -d "$work/classes" @"$work/sources"
find "$work/classes" -name '*.class' >"$work/class-files"
"$tools/d8" --release --min-api 24 --lib "$platform" --output "$work/dex" @"$work/class-files"

# cargo-apk leaves the APK as it was before aligning and signing; add to that.
cp "$target/$profile/apk/enigma-slint-unaligned.apk" "$work/app.apk"
(cd "$work/dex" && "$tools/aapt" add "$work/app.apk" classes.dex >/dev/null)
"$tools/zipalign" -f 4 "$work/app.apk" "$work/aligned.apk"
"$tools/apksigner" sign --ks "$keystore" --ks-pass env:KEY_PASS --out "$work/signed.apk" "$work/aligned.apk"
"$tools/apksigner" verify "$work/signed.apk"

mkdir -p "$(dirname "$out")"
cp "$work/signed.apk" "$out"
echo "APK: $out"
