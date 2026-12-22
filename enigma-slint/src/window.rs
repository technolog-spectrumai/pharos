//! The window: Slint on the main thread, the engine on a tokio runtime.
//! Callbacks hand work to the runtime; results come back through
//! `upgrade_in_event_loop`.

use crate::engine::{self, demo, FriendLine, MsgLine, Session, StatusLine, Taken, Vault};
use anyhow::Result;
use pharos_node::net::{MemNet, Net, TorNet};
use pharos_node::{parse_fp, Event, Node};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

slint::include_modules!();

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Over Tor, as Enigma always is.
    Tor,
    /// No network: a friend in this process (`--demo`).
    Demo,
}

pub struct Options {
    pub data: PathBuf,
    pub mode: Mode,
}

struct Ctx {
    rt: tokio::runtime::Handle,
    vault: Vault,
    mode: Mode,
    ui: slint::Weak<AppWindow>,
    /// The open conversation (a friend's id), as the engine's events see it.
    current: Mutex<String>,
    /// Ends the running session.
    stop: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

thread_local! {
    /// Decoded pictures of the open session, by message id. Main thread only
    /// (a Slint image does not cross threads); emptied on lock.
    static PICTURES: std::cell::RefCell<std::collections::HashMap<String, slint::Image>> = Default::default();
}

impl Ctx {
    fn ui(&self, f: impl FnOnce(AppWindow) + Send + 'static) {
        let _ = self.ui.upgrade_in_event_loop(f);
    }
}

pub fn run(opts: Options) -> Result<()> {
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    let ui = AppWindow::new()?;
    let vault = Vault::open(&opts.data.join("profiles").join("default"))?;
    ui.set_vault_exists(vault.exists());
    let ctx = Arc::new(Ctx { rt: rt.handle().clone(), vault, mode: opts.mode, ui: ui.as_weak(), current: Mutex::new(String::new()), stop: Mutex::new(None) });

    let c = ctx.clone();
    ui.on_unlock(move |pass| open_vault(&c, None, pass.to_string()));
    let (c, w) = (ctx.clone(), ui.as_weak());
    ui.on_setup(move |name, pass, again| {
        let ui = w.unwrap();
        if name.trim().is_empty() {
            ui.set_gate_error("Choose a name.".into());
        } else if pass.is_empty() {
            ui.set_gate_error("Choose a passphrase.".into());
        } else if pass != again {
            ui.set_gate_error("The two passphrases differ.".into());
        } else {
            open_vault(&c, Some(name.trim().to_string()), pass.to_string());
        }
    });
    let (c, w) = (ctx.clone(), ui.as_weak());
    ui.on_lock(move || {
        if let Some(stop) = c.stop.lock().unwrap().take() {
            stop();
        }
        c.vault.lock();
        c.current.lock().unwrap().clear();
        PICTURES.with(|p| p.borrow_mut().clear());
        let ui = w.unwrap();
        ui.set_friends(ModelRc::default());
        ui.set_messages(ModelRc::default());
        ui.set_current("".into());
        ui.set_talk_note("".into());
        ui.set_pairing(false);
        ui.set_relay_open(false);
        ui.set_relay_onion("".into());
        ui.set_relay_code("".into());
        ui.set_relay_qr(Default::default());
        ui.set_relay_owner(false);
        ui.set_relay_note("".into());
        ui.set_relay_status(ModelRc::default());
        ui.set_relay_status_error("".into());
        ui.set_pair_code("".into());
        ui.set_pair_reply("".into());
        ui.set_pair_note("".into());
        ui.set_gate_error("".into());
        ui.set_screen(Screen::Gate);
    });

    ui.run()?;
    if let Some(stop) = ctx.stop.lock().unwrap().take() {
        stop();
    }
    Ok(())
}

/// Create (with a name) or unlock the vault off the main thread — Argon2id
/// takes a moment — then start the engine.
fn open_vault(ctx: &Arc<Ctx>, name: Option<String>, pass: String) {
    let ui = ctx.ui.unwrap();
    ui.set_busy(true);
    ui.set_gate_error("".into());
    let c = ctx.clone();
    ctx.rt.spawn_blocking(move || {
        let done = match &name {
            Some(_) => c.vault.setup(&pass, engine::KDF),
            None => c.vault.unlock(&pass),
        };
        drop(pass);
        match done {
            Err(e) => c.ui(move |ui| {
                ui.set_busy(false);
                ui.set_gate_error(sentence(&e).into());
            }),
            Ok(()) => {
                let note = if c.mode == Mode::Tor { "Connecting to Tor…" } else { "Starting…" };
                c.ui(move |ui| {
                    ui.set_busy(false);
                    ui.set_vault_exists(true);
                    ui.set_starting_note(note.into());
                    ui.set_screen(Screen::Starting);
                });
                let c2 = c.clone();
                c.rt.spawn(async move {
                    if let Err(e) = begin(&c2, name.unwrap_or_default()).await {
                        c2.vault.lock();
                        c2.ui(move |ui| {
                            ui.set_gate_error(sentence(&e).into());
                            ui.set_screen(Screen::Gate);
                        });
                    }
                });
            }
        }
    });
}

async fn begin(ctx: &Arc<Ctx>, name: String) -> Result<()> {
    match ctx.mode {
        Mode::Tor => {
            let dir = ctx.vault.dir().join("pharos-tor");
            let tor = pharos_tor::Tor::start(dir.join("state"), dir.join("cache"), false).await?;
            attach(ctx, TorNet(tor), &name, Duration::from_secs(60))?;
        }
        Mode::Demo => {
            let net = MemNet::default();
            // A Relay to try "Your Relay" with: its codes are printed, as on a Pi.
            #[cfg(not(target_os = "android"))]
            {
                let (code, owner) = demo::relay(&net).await?;
                eprintln!("demo Relay, as `relay code` prints it:\n  {code}\nand as `relay owner` prints it (the status):\n  {owner}");
            }
            let s = attach(ctx, net.clone(), &name, Duration::from_secs(2))?;
            demo::friend(&ctx.vault, net, &s.node).await?;
        }
    }
    Ok(())
}

/// Start the engine on `net` and connect the main screen to it.
fn attach<N: Net>(ctx: &Arc<Ctx>, net: N, name: &str, round: Duration) -> Result<Arc<Session<N>>> {
    let c = ctx.clone();
    let session = Session::start(ctx.vault.clone(), net, name, round, move |node, e| match e {
        Event::FriendAdded { .. } | Event::FriendMoved { .. } => show_friends(&c, node),
        Event::Message(m) => {
            if pharos_node::hex(&m.friend) == *c.current.lock().unwrap() {
                show_messages(&c, node, true);
            }
        }
        Event::Status { .. } => show_messages(&c, node, false),
        Event::Changed => {}
    })?;

    let s = session.clone();
    *ctx.stop.lock().unwrap() = Some(Box::new(move || s.stop()));

    let (c, s) = (ctx.clone(), session.clone());
    ctx.ui(move |ui| {
        let node = &s.node;
        ui.set_my_name(node.name().into());
        ui.set_my_fingerprint(node.fingerprint_words().into());
        ui.set_friends(friend_rows(engine::friend_lines(node)));
        ui.set_screen(Screen::Main);

        let (c1, n) = (c.clone(), node.clone());
        ui.on_open_friend(move |id| {
            *c1.current.lock().unwrap() = id.to_string();
            let ui = c1.ui.unwrap();
            let friend = n.friends().into_iter().find(|f| f.id == id.as_str());
            ui.set_current_name(friend.as_ref().map(|f| f.name.clone()).unwrap_or_default().into());
            ui.set_current_stale(friend.is_some_and(|f| f.needs_pairing));
            ui.set_current(id.clone());
            ui.set_talk_note("".into());
            ui.set_messages(msg_rows(engine::msg_lines(&n, &id), &n));
            later_to_end(&ui);
        });

        let (c1, n) = (c.clone(), node.clone());
        ui.on_send(move |text| {
            let id = c1.current.lock().unwrap().clone();
            let Ok(fp) = parse_fp(&id) else { return };
            if n.queue(&fp, text.trim()).is_ok() {
                let ui = c1.ui.unwrap();
                ui.set_talk_note("".into());
                ui.set_messages(msg_rows(engine::msg_lines(&n, &id), &n));
                later_to_end(&ui);
                // Delivery can take a minute over Tor; its outcome arrives as an event.
                let n = n.clone();
                c1.rt.spawn(async move {
                    let _ = n.deliver(&fp).await;
                });
            }
        });

        // A picture: chosen, made small enough off the main thread, then sent
        // like a text. It shows through the engine's own message event.
        let (c1, n) = (c.clone(), node.clone());
        ui.on_send_picture(move || {
            let id = c1.current.lock().unwrap().clone();
            let Ok(fp) = parse_fp(&id) else { return };
            c1.ui.unwrap().set_talk_note("".into());
            let (c2, n) = (c1.clone(), n.clone());
            c1.rt.spawn(async move {
                let Some(picked) = pick_picture("A picture to send").await else { return };
                let fitted = tokio::task::spawn_blocking(move || engine::fit_picture(&picked?)).await;
                let queued = match fitted {
                    Ok(Ok(f)) => n.queue_image(&fp, f.mime, f.data).map(|_| ()),
                    Ok(Err(e)) => Err(e),
                    Err(_) => Err(anyhow::anyhow!("the picture could not be read")),
                };
                match queued {
                    Ok(()) => {
                        let _ = n.deliver(&fp).await;
                    }
                    Err(e) => c2.ui(move |ui| ui.set_talk_note(sentence(&e).into())),
                }
            });
        });

        let (c1, n) = (c.clone(), node.clone());
        ui.on_pairing_opened(move || {
            let ui = c1.ui.unwrap();
            ui.set_pair_note("".into());
            ui.set_pair_reply("".into());
            let (c2, n) = (c1.clone(), n.clone());
            c1.rt.spawn(async move {
                match n.my_pair_code().await {
                    Ok(code) => {
                        let drawn = pharos_qr::Qr::new(&code).map(|q| q.grey(4, 2));
                        c2.ui(move |ui| {
                            if let Ok((side, grey)) = drawn {
                                ui.set_pair_qr(grey_image(side, &grey));
                            }
                            ui.set_pair_code(code.into());
                        });
                    }
                    Err(e) => pair_note(&c2, sentence(&e), true),
                }
            });
        });

        let (c1, n) = (c.clone(), node.clone());
        ui.on_take_code(move |text| take(&c1, &n, text.to_string()));

        // Your Relay: which one, and (with its owner's code) how full it is.
        let (c1, n) = (c.clone(), node.clone());
        ui.on_relay_opened(move || {
            let ui = c1.ui.unwrap();
            ui.set_relay_note("".into());
            show_relay(&c1, &n, &ui);
            ask_status(&c1, &n);
        });
        let (c1, n) = (c.clone(), node.clone());
        ui.on_relay_refresh(move || ask_status(&c1, &n));
        let (c1, n) = (c.clone(), node.clone());
        ui.on_relay_save(move |text| use_relay(&c1, &n, text.to_string()));
        let (c1, n) = (c.clone(), node.clone());
        ui.on_relay_remove(move || use_relay(&c1, &n, String::new()));
        let (c1, n) = (c.clone(), node.clone());
        ui.on_relay_from_picture(move || {
            let (c2, n) = (c1.clone(), n.clone());
            c1.rt.spawn(async move {
                let Some(picked) = pick_picture("A picture of the Relay's QR code").await else { return };
                match tokio::task::spawn_blocking(move || pharos_qr::read_image(&picked?)).await {
                    Ok(Ok(text)) => {
                        let c3 = c2.clone();
                        c2.ui(move |_| use_relay(&c3, &n, text));
                    }
                    Ok(Err(e)) => relay_note(&c2, sentence(&e), true),
                    Err(_) => relay_note(&c2, "The picture could not be read.".into(), true),
                }
            });
        });

        let (c1, n) = (c.clone(), node.clone());
        ui.on_from_picture(move || {
            let (c2, n) = (c1.clone(), n.clone());
            c1.rt.spawn(async move {
                let Some(picked) = pick_picture("A picture of a QR code").await else { return };
                match tokio::task::spawn_blocking(move || pharos_qr::read_image(&picked?)).await {
                    Ok(Ok(text)) => {
                        let c3 = c2.clone();
                        c2.ui(move |_| take(&c3, &n, text));
                    }
                    Ok(Err(e)) => pair_note(&c2, sentence(&e), true),
                    Err(_) => pair_note(&c2, "The picture could not be read.".into(), true),
                }
            });
        });

        let c1 = c.clone();
        ui.on_save_qr(move || {
            let code = c1.ui.unwrap().get_pair_code().to_string();
            let c2 = c1.clone();
            c1.rt.spawn(async move {
                let Some(path) = pick_save("Save your pairing code", "enigma-pairing-code.png").await else { return };
                let done = pharos_qr::png(&code).and_then(|png| Ok(std::fs::write(&path, png)?));
                match done {
                    Ok(()) => pair_note(&c2, format!("Saved to {}.", path.display()), false),
                    Err(e) => pair_note(&c2, sentence(&e), true),
                }
            });
        });
        let c1 = c.clone();
        ui.on_relay_save_qr(move || {
            let code = c1.ui.unwrap().get_relay_code().to_string();
            let c2 = c1.clone();
            c1.rt.spawn(async move {
                let Some(path) = pick_save("Save your Relay's code", "relay-code.png").await else { return };
                let done = pharos_qr::png(&code).and_then(|png| Ok(std::fs::write(&path, png)?));
                match done {
                    Ok(()) => relay_note(&c2, format!("Saved to {}.", path.display()), false),
                    Err(e) => relay_note(&c2, sentence(&e), true),
                }
            });
        });
    });
    Ok(session)
}

/// Act on a scanned or pasted code; called on the main thread.
fn take<N: Net>(ctx: &Arc<Ctx>, node: &Node<N>, text: String) {
    let ui = ctx.ui.unwrap();
    ui.set_pair_busy(true);
    ui.set_pair_reply("".into());
    ui.set_pair_note(if pharos_id::is_pair_code(&text) { "Reaching your friend over Tor. This can take a minute…" } else { "" }.into());
    ui.set_pair_note_bad(false);
    let (c, n) = (ctx.clone(), node.clone());
    ctx.rt.spawn(async move {
        let taken = engine::take_code(&c.vault, &n, &text).await;
        let friends = engine::friend_lines(&n);
        let me_relay = n.relay();
        c.ui(move |ui| {
            ui.set_pair_busy(false);
            ui.set_friends(friend_rows(friends));
            match taken {
                Ok(Taken::Friend { name, reply }) => {
                    ui.set_pair_note(format!("{name} is now your friend.").into());
                    ui.set_pair_reply(reply.unwrap_or_default().into());
                }
                Ok(Taken::Reply) => ui.set_pair_note("Your friend's reply is in. You can write to each other.".into()),
                Ok(Taken::Relay) => ui.set_pair_note(format!("Using the Relay {}.", me_relay.unwrap_or_default()).into()),
                Err(e) => {
                    ui.set_pair_note(sentence(&e).into());
                    ui.set_pair_note_bad(true);
                }
            }
        });
    });
}

/// The Relay in use and whether its status is ours to read; main thread.
fn show_relay<N: Net>(ctx: &Arc<Ctx>, node: &Node<N>, ui: &AppWindow) {
    ui.set_relay_onion(node.relay().unwrap_or_default().into());
    let code = engine::relay_code(&ctx.vault, node).unwrap_or_default();
    match pharos_qr::Qr::new(&code).map(|q| q.grey(4, 2)) {
        Ok((side, grey)) if !code.is_empty() => ui.set_relay_qr(grey_image(side, &grey)),
        _ => ui.set_relay_qr(Default::default()),
    }
    ui.set_relay_code(code.into());
    ui.set_relay_owner(engine::owner_key(&ctx.vault, node).is_some());
}

/// Use the Relay `text` names (empty: none); main thread. Enigma connects to
/// it first, which over Tor can take a minute.
fn use_relay<N: Net>(ctx: &Arc<Ctx>, node: &Node<N>, text: String) {
    let ui = ctx.ui.unwrap();
    ui.set_relay_busy(true);
    ui.set_relay_note(if text.trim().is_empty() { "" } else { "Connecting to the Relay over Tor…" }.into());
    ui.set_relay_note_bad(false);
    let (c, n) = (ctx.clone(), node.clone());
    ctx.rt.spawn(async move {
        let done = engine::set_relay(&c.vault, &n, &text).await;
        let c2 = c.clone();
        c.ui(move |ui| {
            ui.set_relay_busy(false);
            show_relay(&c2, &n, &ui);
            match done {
                Ok(()) => {
                    ui.set_relay_note(if n.relay().is_some() { "This is now your Relay." } else { "You use no Relay now." }.into());
                    ui.set_relay_status(ModelRc::default());
                    ui.set_relay_status_error("".into());
                    ask_status(&c2, &n);
                }
                Err(e) => {
                    ui.set_relay_note(sentence(&e).into());
                    ui.set_relay_note_bad(true);
                }
            }
        });
    });
}

/// Ask our Relay how full it is, if we hold its owner's code; main thread.
fn ask_status<N: Net>(ctx: &Arc<Ctx>, node: &Node<N>) {
    let ui = ctx.ui.unwrap();
    if engine::owner_key(&ctx.vault, node).is_none() || ui.get_relay_status_busy() {
        return;
    }
    ui.set_relay_status_busy(true);
    let (c, n) = (ctx.clone(), node.clone());
    ctx.rt.spawn(async move {
        let status = engine::relay_status(&c.vault, &n).await;
        c.ui(move |ui| {
            ui.set_relay_status_busy(false);
            match status {
                Ok(s) => {
                    ui.set_relay_status(status_rows(engine::status_lines(&s)));
                    ui.set_relay_status_error("".into());
                }
                Err(e) => ui.set_relay_status_error(sentence(&e).into()),
            }
        });
    });
}

fn status_rows(lines: Vec<StatusLine>) -> ModelRc<StatusRow> {
    let rows: Vec<StatusRow> = lines.into_iter().map(|l| StatusRow { label: l.label.into(), value: l.value.into(), warn: l.warn }).collect();
    ModelRc::new(VecModel::from(rows))
}

fn relay_note(ctx: &Arc<Ctx>, text: String, bad: bool) {
    ctx.ui(move |ui| {
        ui.set_relay_note(text.into());
        ui.set_relay_note_bad(bad);
    });
}

fn pair_note(ctx: &Arc<Ctx>, text: String, bad: bool) {
    ctx.ui(move |ui| {
        ui.set_pair_note(text.into());
        ui.set_pair_note_bad(bad);
    });
}

fn show_friends<N: Net>(ctx: &Arc<Ctx>, node: &Node<N>) {
    let lines = engine::friend_lines(node);
    ctx.ui(move |ui| ui.set_friends(friend_rows(lines)));
}

fn show_messages<N: Net>(ctx: &Arc<Ctx>, node: &Node<N>, to_end: bool) {
    let id = ctx.current.lock().unwrap().clone();
    if id.is_empty() {
        return;
    }
    let lines = engine::msg_lines(node, &id);
    let node = node.clone();
    ctx.ui(move |ui| {
        // The conversation may have changed while this was on its way.
        if ui.get_current() == id.as_str() {
            ui.set_messages(msg_rows(lines, &node));
            if to_end {
                later_to_end(&ui);
            }
        }
    });
}

/// Scroll to the newest message once the new rows have been laid out.
fn later_to_end(ui: &AppWindow) {
    let w = ui.as_weak();
    slint::Timer::single_shot(Duration::from_millis(30), move || {
        if let Some(ui) = w.upgrade() {
            ui.invoke_to_end();
        }
    });
}

fn friend_rows(lines: Vec<FriendLine>) -> ModelRc<FriendRow> {
    let rows: Vec<FriendRow> = lines
        .into_iter()
        .map(|f| FriendRow { id: f.id.into(), name: f.name.into(), fingerprint: f.fingerprint.into(), note: f.note.into(), initial: f.initial.into(), needs_pairing: f.needs_pairing })
        .collect();
    ModelRc::new(VecModel::from(rows))
}

/// Rows for the conversation; main thread. A picture is decoded the first
/// time it is shown and kept until lock.
fn msg_rows<N: Net>(lines: Vec<MsgLine>, node: &Node<N>) -> ModelRc<MsgRow> {
    rows_with(lines, |id| engine::picture_bytes(node, id))
}

fn rows_with(lines: Vec<MsgLine>, bytes: impl Fn(&str) -> Option<Vec<u8>>) -> ModelRc<MsgRow> {
    let rows: Vec<MsgRow> = lines
        .into_iter()
        .map(|m| {
            let picture = if m.picture { picture(&m.id, &bytes) } else { None };
            // A picture that is gone or cannot be read is said in words.
            let text = if m.picture && picture.is_none() { "[a picture that cannot be shown]".into() } else { m.text };
            MsgRow { id: m.id.into(), text: text.into(), mine: m.mine, time: m.time.into(), status: m.status.into(), has_picture: picture.is_some(), picture: picture.unwrap_or_default() }
        })
        .collect();
    ModelRc::new(VecModel::from(rows))
}

fn picture(id: &str, bytes: &impl Fn(&str) -> Option<Vec<u8>>) -> Option<slint::Image> {
    if let Some(known) = PICTURES.with(|p| p.borrow().get(id).cloned()) {
        return Some(known);
    }
    let (w, h, rgba) = engine::show_picture(&bytes(id)?).ok()?;
    let img = slint::Image::from_rgba8(slint::SharedPixelBuffer::clone_from_slice(&rgba, w, h));
    PICTURES.with(|p| p.borrow_mut().insert(id.to_string(), img.clone()));
    Some(img)
}

fn grey_image(side: usize, grey: &[u8]) -> slint::Image {
    let mut buf = slint::SharedPixelBuffer::<slint::Rgb8Pixel>::new(side as u32, side as u32);
    for (px, g) in buf.make_mut_slice().iter_mut().zip(grey) {
        *px = slint::Rgb8Pixel { r: *g, g: *g, b: *g };
    }
    slint::Image::from_rgb8(buf)
}

/// An error as one sentence for the screen.
fn sentence(e: &anyhow::Error) -> String {
    let s = e.to_string();
    let mut c = s.chars();
    let s = match c.next() {
        Some(first) => first.to_uppercase().chain(c).collect::<String>(),
        None => "Something went wrong".into(),
    };
    if s.ends_with(['.', '!', '?', '…']) {
        s
    } else {
        s + "."
    }
}

/// A picture the person chooses: its bytes, or `None` when they choose none.
#[cfg(not(target_os = "android"))]
async fn pick_picture(title: &str) -> Option<anyhow::Result<Vec<u8>>> {
    let f = rfd::AsyncFileDialog::new().set_title(title).add_filter("Pictures", &["png", "jpg", "jpeg", "webp"]).pick_file().await?;
    let path = f.path().to_path_buf();
    Some(tokio::task::spawn_blocking(move || engine::picture_file(&path)).await.unwrap_or_else(|_| Err(anyhow::anyhow!("the picture could not be read"))))
}

#[cfg(not(target_os = "android"))]
async fn pick_save(title: &str, name: &str) -> Option<PathBuf> {
    let f = rfd::AsyncFileDialog::new().set_title(title).set_file_name(name).add_filter("PNG", &["png"]).save_file().await?;
    Some(f.path().to_path_buf())
}

// Android: the system's own picker (see android.rs). It shows no title.
#[cfg(target_os = "android")]
async fn pick_picture(_title: &str) -> Option<anyhow::Result<Vec<u8>>> {
    crate::android::pick_picture().await
}

// Saving a file on Android is not built yet (Stage 9).
#[cfg(target_os = "android")]
async fn pick_save(_title: &str, _name: &str) -> Option<PathBuf> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use i_slint_backend_testing::ElementHandle;
    use std::cell::RefCell;
    use std::rc::Rc;

    fn one(ui: &AppWindow, label: &str) -> ElementHandle {
        let mut found: Vec<_> = ElementHandle::find_by_accessible_label(ui, label).collect();
        assert_eq!(found.len(), 1, "one element labelled {label:?}");
        found.remove(0)
    }

    /// The gate, driven as a person would: by what the fields and buttons are called.
    #[test]
    fn the_gate_asks_to_create_then_to_unlock() {
        i_slint_backend_testing::init_no_event_loop();
        let ui = AppWindow::new().unwrap();
        ui.show().unwrap();
        let asked = Rc::new(RefCell::new(Vec::<String>::new()));

        let a = asked.clone();
        ui.on_setup(move |name, pass, again| a.borrow_mut().push(format!("setup {name}/{pass}/{again}")));
        let a = asked.clone();
        ui.on_unlock(move |pass| a.borrow_mut().push(format!("unlock {pass}")));

        // No vault yet: name, passphrase twice, "Create".
        ui.set_vault_exists(false);
        one(&ui, "Your name").set_accessible_value("Ada");
        one(&ui, "Passphrase").set_accessible_value("pass");
        one(&ui, "Passphrase again").set_accessible_value("pass");
        one(&ui, "Create").invoke_accessible_default_action();
        assert!(ElementHandle::find_by_accessible_label(&ui, "Unlock").next().is_none());

        // A vault exists: only the passphrase, "Unlock".
        ui.set_vault_exists(true);
        assert!(ElementHandle::find_by_accessible_label(&ui, "Your name").next().is_none());
        one(&ui, "Passphrase").set_accessible_value("secret");
        one(&ui, "Unlock").invoke_accessible_default_action();

        assert_eq!(*asked.borrow(), ["setup Ada/pass/pass", "unlock secret"]);
    }

    /// "Your Relay": without the owner's code it says how to get one; with
    /// it, the status lines, or the Relay's refusal in their place.
    #[test]
    fn the_relay_screen_shows_the_status_only_to_its_owner() {
        i_slint_backend_testing::init_no_event_loop();
        let ui = AppWindow::new().unwrap();
        ui.show().unwrap();
        ui.set_screen(Screen::Main);
        let asked = Rc::new(RefCell::new(Vec::<String>::new()));
        let a = asked.clone();
        ui.on_relay_opened(move || a.borrow_mut().push("opened".into()));
        let a = asked.clone();
        ui.on_relay_save(move |t| a.borrow_mut().push(format!("save {t}")));
        let a = asked.clone();
        ui.on_relay_refresh(move || a.borrow_mut().push("refresh".into()));
        let a = asked.clone();
        ui.on_relay_remove(move || a.borrow_mut().push("remove".into()));
        let has = |label: &str| ElementHandle::find_by_accessible_label(&ui, label).count();

        one(&ui, "Your Relay").invoke_accessible_default_action();
        assert_eq!((has("No Relay"), has("Stop using it"), has("Ask again")), (1, 0, 0));
        one(&ui, "Relay code").set_accessible_value("pharos-owner:ABC");
        one(&ui, "Use").invoke_accessible_default_action();

        // The Relay by its public code: no status, and why. Its code is shown as a QR picture.
        assert_eq!(has("Your Relay's code as a QR code"), 0);
        ui.set_relay_onion("abc.onion".into());
        ui.set_relay_code("pharos-relay:ABC".into());
        assert_eq!(has("Your Relay's code as a QR code"), 1);
        let a = asked.clone();
        ui.on_relay_save_qr(move || a.borrow_mut().push("save qr".into()));
        one(&ui, "Save the Relay's code as PNG").invoke_accessible_default_action();
        assert_eq!((has("Relay abc.onion"), has("Stop using it"), has("Ask again")), (1, 1, 0));

        // With the owner's code: the lines, one of them a warning.
        ui.set_relay_owner(true);
        let line = |label: &str, value: &str, warn| StatusLine { label: label.into(), value: value.into(), warn };
        ui.set_relay_status(status_rows(vec![line("Waiting", "7 messages (1.5 MB).", false), line("Encryption", "The disk is NOT encrypted: see the Relay's guide.", true)]));
        assert_eq!((has("Waiting: 7 messages (1.5 MB)."), has("Encryption: The disk is NOT encrypted: see the Relay's guide.")), (1, 1));
        one(&ui, "Ask again").invoke_accessible_default_action();
        one(&ui, "Stop using it").invoke_accessible_default_action();

        // A refusal takes the lines' place.
        ui.set_relay_status_error("The Relay does not accept this owner's code.".into());
        assert_eq!((has("Waiting: 7 messages (1.5 MB)."), has("The Relay does not accept this owner's code.")), (0, 1));

        assert_eq!(*asked.borrow(), ["opened", "save pharos-owner:ABC", "save qr", "refresh", "remove"]);
    }

    /// The main screen shows what the engine hands it, and a click opens a friend.
    #[test]
    fn the_friends_list_opens_a_conversation() {
        i_slint_backend_testing::init_no_event_loop();
        let ui = AppWindow::new().unwrap();
        ui.show().unwrap();
        ui.set_screen(Screen::Main);
        ui.set_friends(friend_rows(vec![FriendLine { id: "0a".into(), name: "Ada".into(), fingerprint: "AAAA".into(), note: "direct only".into(), initial: "A".into(), needs_pairing: false }]));
        let opened = Rc::new(RefCell::new(String::new()));
        let o = opened.clone();
        ui.on_open_friend(move |id| *o.borrow_mut() = id.to_string());
        one(&ui, "Ada").invoke_accessible_default_action();
        assert_eq!(*opened.borrow(), "0a");

        ui.set_current("0a".into());
        let hello = MsgLine { id: "01".into(), text: "hello there".into(), mine: false, time: "10:00".into(), status: "".into(), picture: false };
        // Two pictures: one that decodes, one whose bytes are gone.
        let shot = MsgLine { id: "02".into(), text: "".into(), mine: true, time: "10:01".into(), status: "delivered".into(), picture: true };
        let lost = MsgLine { id: "03".into(), picture: true, ..shot.clone() };
        let png = pharos_qr::png("a picture").unwrap();
        ui.set_messages(rows_with(vec![hello, shot, lost], |id| (id == "02").then(|| png.clone())));
        assert_eq!(ElementHandle::find_by_accessible_label(&ui, "hello there").count(), 1);
        assert_eq!(ElementHandle::find_by_accessible_label(&ui, "Picture").count(), 1);
        assert_eq!(ElementHandle::find_by_accessible_label(&ui, "[a picture that cannot be shown]").count(), 1);

        let asked = Rc::new(RefCell::new(0));
        let a = asked.clone();
        ui.on_send_picture(move || *a.borrow_mut() += 1);
        one(&ui, "Picture…").invoke_accessible_default_action();
        assert_eq!(*asked.borrow(), 1);

        // A friend from before the new keys cannot be written to.
        ui.set_current_stale(true);
        assert_eq!(one(&ui, "Write a message").accessible_enabled(), Some(false));
    }
}
