//! The share menu, as on Android: a link or a text goes to Messages,
//! Novagram, Mail or a chat app installed in Android (WhatsApp, Signal,
//! Telegram...), or is copied. Files go to a paired Bluetooth device, and
//! the same menu asks about the ones that come from there.

use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::controller::{self, Shared};
use crate::i18n::{tr, trf};
use crate::{AppEntry, AppWindow, Icons, MailG, Msg, ShareG, Shell, Sys};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Mutex, Once};
use std::time::Duration;

/// The files the menu is open for
static FILES: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
/// Who waits for a yes or a no: the menu is open for a file that wants in
static ANSWER: Mutex<Option<mpsc::Sender<bool>>> = Mutex::new(None);

/// Android apps that take a shared text, in this order when installed
const ANDROID: &[&str] = &[
    "com.whatsapp", "com.whatsapp.w4b", "org.thoughtcrime.securesms", "org.telegram.messenger", "org.telegram.messenger.web",
    "org.thunderdog.challegram", "com.facebook.orca", "com.instagram.android", "com.discord", "com.viber.voip",
    "jp.naver.line.android", "im.vector.app", "com.google.android.gm", "com.google.android.apps.messaging", "com.Slack",
    "com.microsoft.teams", "com.twitter.android", "com.reddit.frontpage",
];

/// Opens the menu for a title (subject of a mail) and a text or a link
pub fn share(ui: &AppWindow, title: &str, text: &str) {
    if text.trim().is_empty() {
        return;
    }
    let cat = controller::catalog();
    let mut ids: Vec<String> = vec!["messages".into()];
    if cat.iter().any(|(id, ..)| id == "novagram") {
        ids.push("novagram".into());
    }
    ids.push("mail".into());
    for pkg in ANDROID {
        if cat.iter().any(|(id, _, android, _)| *android && id == pkg) {
            ids.push(pkg.to_string());
        }
    }
    let targets = controller::entries_for(ui, &ids);
    let g = ui.global::<ShareG>();
    g.set_title(title.into());
    g.set_text(text.into());
    g.set_heading("".into());
    g.set_targets(ModelRc::new(VecModel::from(targets)));
    g.set_open(true);
}

fn file_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Opens the menu for files: the paired devices they can go to
pub fn share_files(ui: &AppWindow, files: Vec<PathBuf>) {
    let what = match files.as_slice() {
        [] => return controller::toast(ui, "Select files, not folders"),
        [f] => file_name(f),
        more => trf("%1 files", &[&more.len().to_string()]),
    };
    if !ui.global::<Sys>().get_bt_on() {
        return controller::toast(ui, "Turn Bluetooth on first");
    }
    *FILES.lock().unwrap() = files;
    let w = ui.as_weak();
    std::thread::spawn(move || {
        let devices: Vec<_> = crate::system::bt_devices().into_iter().filter(|d| d.paired).collect();
        let _ = slint::invoke_from_event_loop(move || {
            let Some(ui) = w.upgrade() else { return };
            if devices.is_empty() {
                return controller::toast(&ui, "No paired device yet: Settings, Connected devices");
            }
            let glyph = ui.global::<Icons>().get_bluetooth_f();
            menu(&ui, tr("Send with Bluetooth"), what, devices.into_iter().map(|d| (format!("bt:{}", d.mac), d.name, glyph.clone())));
        });
    });
}

/// Opens the menu with choices of its own: id, name and icon of each
fn menu(ui: &AppWindow, heading: String, text: String, choices: impl Iterator<Item = (String, String, SharedString)>) {
    let looks = controller::entries_for(ui, &["settings".into()]).pop().unwrap_or_default();
    let entry = |(id, name, glyph): (String, String, SharedString)| AppEntry { id: id.into(), name: name.into(), glyph, ..looks.clone() };
    let g = ui.global::<ShareG>();
    g.set_heading(heading.into());
    g.set_text(text.into());
    g.set_targets(ModelRc::new(VecModel::from(choices.map(entry).collect::<Vec<_>>())));
    g.set_open(true);
}

/// Takes files from paired devices into Downloads, from the first time Bluetooth is on
#[cfg(feature = "native")]
pub fn receive() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let Some(bus) = crate::mpris::session_bus() else { return };
        std::thread::spawn(move || {
            let to = crate::files::home().join("Downloads");
            let _ = std::fs::create_dir_all(&to);
            let said = |who: &str, file: &str, done: Option<f32>| {
                let text = match done {
                    None => tr("Not received"),
                    Some(p) if p < 1.0 => file.to_string(),
                    _ => trf("%1 is in Downloads", &[file]),
                };
                controller::work_notif("bt-get", "files", who, &text, done.filter(|p| *p < 1.0));
            };
            let end = crate::obex::receive(&bus, &to, ask, said);
            eprintln!("bluetooth: no more files from other devices: {end:?}");
        });
    });
}

/// May this device send this file? Its name if it is paired and the answer is yes
#[cfg(feature = "native")]
fn ask(mac: &str, file: &str, size: u64) -> Option<String> {
    let who = crate::system::bt_devices().into_iter().find(|d| d.paired && d.mac == mac)?.name;
    let (yes, answer) = mpsc::channel();
    *ANSWER.lock().unwrap() = Some(yes);
    let (heading, what) = (trf("Take a file from %1?", &[&who]), format!("{file}\n{}", crate::files::human_size(size)));
    let _ = slint::invoke_from_event_loop(move || {
        let Some(ui) = controller::ui_handle() else { return };
        let i = ui.global::<Icons>();
        menu(&ui, heading, what, [("yes".into(), tr("Accept"), i.get_check()), ("no".into(), tr("Decline"), i.get_close())].into_iter());
        if !ui.global::<Sys>().get_dnd_on() {
            controller::alert(&ui, crate::feedback::Sound::Notification, 220);
        }
    });
    // obexd waits a minute at most
    let took = answer.recv_timeout(Duration::from_secs(50));
    if took.is_err() {
        let _ = slint::invoke_from_event_loop(|| {
            if let Some(ui) = controller::ui_handle().filter(|_| ANSWER.lock().unwrap().take().is_some()) {
                ui.global::<ShareG>().set_open(false);
            }
        });
    }
    took.unwrap_or(false).then_some(who)
}

/// Sends the files, with a notification that follows them
#[cfg(feature = "native")]
fn send_files(mac: String, to: String) {
    let files = std::mem::take(&mut *FILES.lock().unwrap());
    std::thread::spawn(move || {
        let said = |f: &Path, done: f32| controller::work_notif("bt-send", "files", &to, &file_name(f), Some(done));
        let sent = crate::mpris::session_bus().is_some_and(|bus| {
            crate::obex::send(&bus, &mac, &files, said).inspect_err(|e| eprintln!("bluetooth: files to {mac}: {e}")).is_ok()
        });
        let text = if sent { tr("Sent") } else { tr("Not sent. Is its Bluetooth on, and did it accept?") };
        controller::work_notif("bt-send", "files", &to, &text, None);
    });
}

fn open_app(ui: &AppWindow, id: &str) {
    let w = ui.window().size().to_logical(ui.window().scale_factor());
    ui.global::<Shell>().invoke_open_app(id.into(), w.width / 2.0 - 28.0, w.height / 2.0 - 28.0, 56.0);
}

pub fn wire(ui: &AppWindow, _st: &Shared) {
    let g = ui.global::<ShareG>();
    g.on_share(|title, text| {
        if let Some(ui) = controller::ui_handle() {
            share(&ui, &title, &text);
        }
    });
    g.on_copy(|| {
        let Some(ui) = controller::ui_handle() else { return };
        let g = ui.global::<ShareG>();
        controller::clip_copied(&g.get_text());
        g.set_open(false);
        controller::toast(&ui, "Copied");
    });
    g.on_pick(|id| {
        let Some(ui) = controller::ui_handle() else { return };
        let g = ui.global::<ShareG>();
        let text = g.get_text().to_string();
        let title = g.get_title().to_string();
        g.set_open(false);
        // closed without a choice comes here too, with no id
        if let Some(who) = ANSWER.lock().unwrap().take() {
            let _ = who.send(id == "yes");
            return;
        }
        #[cfg(feature = "native")]
        if let Some(mac) = id.strip_prefix("bt:") {
            use slint::Model;
            let to = g.get_targets().iter().find(|t| t.id == id).map(|t| t.name.to_string()).unwrap_or_default();
            return send_files(mac.to_string(), to);
        }
        match id.as_str() {
            "" => {}
            "messages" => {
                let m = ui.global::<Msg>();
                m.invoke_close_thread();
                m.set_draft(text.into());
                m.set_share_gen(m.get_share_gen() + 1);
                open_app(&ui, "messages");
            }
            "mail" => {
                let m = ui.global::<MailG>();
                m.set_c_to("".into());
                m.set_c_cc("".into());
                m.set_c_bcc("".into());
                m.set_c_subject(title.into());
                m.set_c_body(text.into());
                m.set_c_gen(m.get_c_gen() + 1);
                m.set_composing(true);
                open_app(&ui, "mail");
            }
            "novagram" => {
                // Novagram asks which chat; the text waits in its box
                open_app(&ui, "novagram");
                #[cfg(feature = "native")]
                crate::ctl_novagram::share(&ui, &text, Vec::new());
                #[cfg(not(feature = "native"))]
                controller::clip_copied(&text);
            }
            pkg => {
                open_app(&ui, pkg);
                let pkg = pkg.to_string();
                std::thread::spawn(move || {
                    // a moment for the app to be in front, then Android's own share
                    std::thread::sleep(std::time::Duration::from_millis(800));
                    if !crate::system::helper(&["android", "share", &pkg, &text]) {
                        controller::toast_any("This app did not take it. The text is copied: paste it there");
                        let t = text.clone();
                        let _ = slint::invoke_from_event_loop(move || controller::clip_copied(&t));
                    }
                });
            }
        }
    });
}
