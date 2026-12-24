//! Files to another device over Bluetooth (OBEX Object Push), through obexd of BlueZ. It is on
//! the session bus, which starts it when it is asked for something.

use crate::mpris::{odd, Arg, Conn, Val, BUS, BUS_PATH};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

const OBEX: &str = "org.bluez.obex";
/// The other side may have to say yes to each file
const PATIENCE: Duration = Duration::from_secs(180);

/// Sends `files` one after the other to the paired device `mac`. `said`: which one is on its
/// way, and how much of it is there (0 to 1)
pub fn send(bus: &str, mac: &str, files: &[PathBuf], said: impl Fn(&Path, f32)) -> io::Result<()> {
    let mut c = Conn::open(bus, Some(PATIENCE))?;
    let changes = "type='signal',sender='org.bluez.obex',interface='org.freedesktop.DBus.Properties'";
    c.send(BUS, BUS_PATH, BUS, "AddMatch", &[Arg::Str(changes)], false)?;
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
