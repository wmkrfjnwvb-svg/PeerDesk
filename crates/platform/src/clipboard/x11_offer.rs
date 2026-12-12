//! X11 剪贴板所有者。TARGETS 只报告格式；请求 URI 列表时才读取远端文件。
use peerdesk_net::clipsync::FileOffer;
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{
    AtomEnum, ConnectionExt, CreateWindowAux, PropMode, SelectionNotifyEvent,
    SelectionRequestEvent, WindowClass, SELECTION_NOTIFY_EVENT,
};
use x11rb::protocol::Event;
use x11rb::wrapper::ConnectionExt as _;
use x11rb::{CURRENT_TIME, NONE};

static OWNER: AtomicU32 = AtomicU32::new(NONE);

pub(crate) fn owner() -> u32 {
    OWNER.load(Ordering::Acquire)
}

x11rb::atom_manager! {
    pub Atoms: Cookies {
        CLIPBOARD, TARGETS, URI: b"text/uri-list", GNOME: b"x-special/gnome-copied-files",
        KDE: b"application/x-kde-cutselection",
    }
}

pub(crate) fn publish(offer: FileOffer) -> Result<(), String> {
    let (ready, status) = std::sync::mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("peerdesk-file-selection".into())
        .spawn(move || {
            if let Err(e) = serve(&offer, &ready) {
                let _ = ready.try_send(Err(e.to_string()));
            }
        })
        .map_err(|e| e.to_string())?;
    status.recv().map_err(|e| e.to_string())?
}

struct Owner(u32);
impl Drop for Owner {
    fn drop(&mut self) {
        let _ = OWNER.compare_exchange(self.0, NONE, Ordering::AcqRel, Ordering::Acquire);
    }
}

fn serve(
    offer: &FileOffer,
    ready: &std::sync::mpsc::SyncSender<Result<(), String>>,
) -> Result<(), Box<dyn std::error::Error>> {
    let (conn, screen) = x11rb::connect(None)?;
    let root = conn.setup().roots.get(screen).ok_or("X11 屏幕不可用")?.root;
    let atoms = Atoms::new(&conn)?.reply()?;
    let window = conn.generate_id()?;
    conn.create_window(
        0,
        window,
        root,
        0,
        0,
        1,
        1,
        0,
        WindowClass::INPUT_ONLY,
        0,
        &CreateWindowAux::new(),
    )?
    .check()?;
    conn.set_selection_owner(window, atoms.CLIPBOARD, CURRENT_TIME)?
        .check()?;
    if conn.get_selection_owner(atoms.CLIPBOARD)?.reply()?.owner != window {
        return Err("无法取得剪贴板".into());
    }
    let _owner = Owner(window);
    OWNER.store(window, Ordering::Release);
    ready.send(Ok(()))?;
    loop {
        match conn.wait_for_event()? {
            Event::SelectionClear(_) => return Ok(()),
            Event::SelectionRequest(r) if r.owner == window && r.selection == atoms.CLIPBOARD => {
                let property = respond(&conn, &r, &atoms, offer).unwrap_or(NONE);
                let event = SelectionNotifyEvent {
                    response_type: SELECTION_NOTIFY_EVENT,
                    sequence: 0,
                    time: r.time,
                    requestor: r.requestor,
                    selection: r.selection,
                    target: r.target,
                    property,
                };
                conn.send_event(false, r.requestor, 0u32.into(), event)?
                    .ignore_error();
                conn.flush()?;
            }
            _ => {}
        }
    }
}

fn respond(
    conn: &impl Connection,
    r: &SelectionRequestEvent,
    a: &Atoms,
    offer: &FileOffer,
) -> Result<u32, Box<dyn std::error::Error>> {
    let property = if r.property == NONE {
        r.target
    } else {
        r.property
    };
    if r.target == a.TARGETS {
        conn.change_property32(
            PropMode::REPLACE,
            r.requestor,
            property,
            AtomEnum::ATOM,
            &[a.TARGETS, a.URI, a.GNOME, a.KDE],
        )?
        .check()?;
    } else if r.target == a.KDE {
        conn.change_property8(PropMode::REPLACE, r.requestor, property, a.KDE, b"0")?
            .check()?;
    } else if r.target == a.URI || r.target == a.GNOME {
        let uris = offer.fetch()?.iter().map(|p| uri(p)).collect::<Vec<_>>();
        let text = if r.target == a.GNOME {
            format!("copy\n{}", uris.join("\n"))
        } else {
            format!("{}\r\n", uris.join("\r\n"))
        };
        conn.change_property8(
            PropMode::REPLACE,
            r.requestor,
            property,
            r.target,
            text.as_bytes(),
        )?
        .check()?;
    } else {
        return Ok(NONE);
    }
    Ok(property)
}

fn uri(path: &Path) -> String {
    use std::fmt::Write;
    use std::os::unix::ffi::OsStrExt;
    let mut s = "file://".to_owned();
    for &b in path.as_os_str().as_bytes() {
        if b.is_ascii_alphanumeric() || b"/.-_~".contains(&b) {
            s.push(char::from(b));
        } else {
            let _ = write!(s, "%{b:02X}");
        }
    }
    s
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn separators_in_names_cannot_inject_more_files() {
        assert_eq!(
            uri(Path::new("/tmp/文 #%\nx")),
            "file:///tmp/%E6%96%87%20%23%25%0Ax"
        );
    }
}
