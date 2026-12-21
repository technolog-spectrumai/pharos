//! Desktop start. `--demo` runs without Tor, against a friend that lives in
//! this process (for a look at the window, and for screenshots);
//! `--data DIR` keeps the profile somewhere else.

use enigma_slint::{run, Mode, Options};

fn main() -> anyhow::Result<()> {
    let mut mode = Mode::Tor;
    let mut data = None;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--demo" => mode = Mode::Demo,
            "--data" => data = args.next().map(std::path::PathBuf::from),
            other => anyhow::bail!("unknown argument {other}; use --demo and --data DIR"),
        }
    }
    let data = match data {
        Some(d) => d,
        None => enigma_slint::default_data_dir()?,
    };
    run(Options { data, mode })
}
