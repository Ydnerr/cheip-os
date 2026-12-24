//! Files to and from another device over Bluetooth (OBEX Object Push), through obexd of BlueZ. It
//! is on the session bus, which starts it when it is asked for something.

use crate::mpris::{odd, Arg, Conn, Val, BUS, BUS_PATH, CALL};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

const OBEX: &str = "org.bluez.obex";
const CHANGES: &str = "type='signal',sender='org.bluez.obex',interface='org.freedesktop.DBus.Properties'";
/// The other side may have to say yes to each file
const PATIENCE: Duration = Duration::from_secs(180);

/// Sends `files` one after the other to the paired device `mac`. `said`: which one is on its
/// way, and how much of it is there (0 to 1)
pub fn send(bus: &str, mac: &str, files: &[PathBuf], said: impl Fn(&Path, f32)) -> io::Result<()> {
    let mut c = Conn::open(bus, Some(PATIENCE))?;
    c.send(BUS, BUS_PATH, BUS, "AddMatch", &[Arg::Str(CHANGES)], false)?;
    c.start = true;
    let to = [Arg::Str(mac), Arg::Opts(&[("Target", "opp")])];
    let id = c.send(OBEX, "/org/bluez/obex", "org.bluez.obex.Client1", "CreateSession", &to, true)?;
    // obexd ends the session when this connection closes
    let session = match c.answer(id)?.into_iter().next() {
        Some(Val::Str(s)) => s,
        _ => return Err(odd("no session")),
    };
    for f in files {
        said(f, 0.0);
        let id = c.send(OBEX, &session, "org.bluez.obex.ObjectPush1", "SendFile", &[Arg::Str(&f.to_string_lossy())], true)?;
        let answer = c.answer(id)?;
        let [Val::Str(transfer), state] = answer.as_slice() else { return Err(odd("no transfer")) };
        let size = if let Some(Val::Int(n)) = state.get("Size") { (*n).max(1) } else { 1 };
        loop {
            let m = c.read()?;
            let Some(new) = m.body.get(1).filter(|_| m.path == *transfer) else { continue };
            if let Some(Val::Int(n)) = new.get("Transferred") {
                said(f, (*n as f32 / size as f32).min(1.0));
            }
            match new.get("Status") {
                Some(Val::Str(s)) if s == "complete" => break,
                Some(Val::Str(s)) if s == "error" => return Err(odd("not taken")),
                _ => {}
            }
        }
    }
    Ok(())
}

/// Takes files into the folder `to`, for as long as the bus is there. `ask`: may the device at
/// this address send this file, so big? Its name if so; the rest of that lot then comes without
/// asking. `said`: the device, the file, and how much of it is there (0 to 1), or None when it
/// did not make it
pub fn receive(bus: &str, to: &Path, ask: impl Fn(&str, &str, u64) -> Option<String>, said: impl Fn(&str, &str, Option<f32>)) -> io::Result<()> {
    let mut c = Conn::open(bus, None)?;
    c.send(BUS, BUS_PATH, BUS, "AddMatch", &[Arg::Str(CHANGES)], false)?;
    c.start = true;
    let id = c.send(OBEX, "/org/bluez/obex", "org.bluez.obex.AgentManager1", "RegisterAgent", &[Arg::Path("/cheip/files")], true)?;
    c.answer(id)?;
    let about = |c: &mut Conn, path: &str, what: &str| {
        let id = c.send(OBEX, path, "org.freedesktop.DBus.Properties", "GetAll", &[Arg::Str(what)], true)?;
        c.answer(id)?.into_iter().next().ok_or_else(|| odd("nothing about it"))
    };
    let text = |v: &Val, key: &str| if let Some(Val::Str(s)) = v.get(key) { s.clone() } else { String::new() };
    let number = |v: &Val, key: &str| if let Some(Val::Int(n)) = v.get(key) { (*n).max(0) as u64 } else { 0 };
    let (mut session, mut who) = (String::new(), None);
    let (mut transfer, mut file, mut size, mut percent) = (String::new(), PathBuf::new(), 0, 0);
    loop {
        let m = c.read()?;
        if let (CALL, "AuthorizePush", Some(Val::Str(path))) = (m.kind, m.member.as_str(), m.body.first()) {
            let t = about(&mut c, path, "org.bluez.obex.Transfer1")?;
            let from = text(&t, "Session");
            let s = about(&mut c, &from, "org.bluez.obex.Session1")?;
            // the name alone: who sends does not choose the folder. obexd writes in its own only
            let name = text(&t, "Name").rsplit('/').next().unwrap_or_default().to_string();
            file = Path::new(&text(&s, "Root")).join(&name);
            (transfer, size, percent) = (path.clone(), number(&t, "Size"), 0);
            if from != session {
                (session, who) = (from, ask(&text(&s, "Destination"), &name, size));
            }
            // to obexd any other error, or none in a minute, is a yes
            c.reply(&m, if who.is_some() { Ok(&name) } else { Err("org.bluez.obex.Error.Rejected") })?;
        } else if let (Some(new), Some(who)) = (m.body.get(1).filter(|_| m.path == transfer), &who) {
            let name = file.file_name().unwrap_or_default().to_string_lossy();
            let done = number(new, "Transferred") * 100 / size.max(1);
            match text(new, "Status").as_str() {
                "complete" => {
                    let at = crate::files::free_name(to, &name);
                    // `to` can be on another disk
                    let kept = std::fs::rename(&file, &at).or_else(|_| std::fs::copy(&file, &at).and_then(|_| std::fs::remove_file(&file)));
                    said(who, &name, kept.ok().map(|()| 1.0));
                }
                "error" => said(who, &name, None),
                _ if done > percent => {
                    percent = done;
                    said(who, &name, Some(done.min(99) as f32 / 100.0));
                }
                _ => {}
            }
        }
    }
}
