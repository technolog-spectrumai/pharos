//! Enigma on Slint — the trial of todo.md, Stage 8.
//!
//! The same engine as the Tauri app (`pharos-node` over Tor, state sealed in a
//! `protasius` vault), with a window drawn by Slint instead of a web view:
//! set up or unlock, the friends list, one conversation, and "Add a friend"
//! with the pairing code as a QR code (shown, saved as a PNG) and a friend's
//! code taken from the clipboard or from a picture of its QR code.
//!
//! It keeps its own profile folder, apart from the Tauri app's, because it
//! does not yet have that app's guards (wipe after wrong passphrases, panic
//! code, idle lock).

#[cfg(target_os = "android")]
mod android;
pub mod engine;
mod window;

pub use window::{run, Mode, Options};

/// Where the trial keeps its profile on a desktop.
#[cfg(not(target_os = "android"))]
pub fn default_data_dir() -> anyhow::Result<std::path::PathBuf> {
    Ok(dirs::data_dir().ok_or_else(|| anyhow::anyhow!("no data folder on this system; use --data DIR"))?.join("com.spectrumaipl.enigma-slint-trial"))
}

#[cfg(target_os = "android")]
#[no_mangle]
fn android_main(app: slint::android::AndroidApp) {
    let data = app.internal_data_path().unwrap_or_else(|| "/data/local/tmp".into());
    android::init(&app);
    slint::android::init(app).expect("the Android backend");
    if let Err(e) = run(Options { data, mode: Mode::Tor }) {
        eprintln!("enigma: {e}");
    }
}
