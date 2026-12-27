//! `org.freedesktop.FileManager1` on the session bus.
//!
//! GNOME's desktop icons extension (DING) opens folders and the trash through this interface, not through the default MIME
//! handler: clicking Home, a folder or Trash calls `ShowFolders` (or `ShowItems`) on `org.freedesktop.FileManager1`. Without
//! an owner, D-Bus activation starts the old service file (often a deleted file manager) and the click does nothing. While
//! rustyfiles is the default file manager it owns this name and hands the requested URIs to the running window.

use std::sync::OnceLock;
use std::sync::mpsc::{self, Sender};
use std::sync::Mutex;

use zbus::blocking::Connection;
use zbus::fdo::{RequestNameFlags, RequestNameReply};
use zbus::interface;

const BUS_NAME: &str = "org.freedesktop.FileManager1";
const OBJECT_PATH: &str = "/org/freedesktop/FileManager1";

type Handler = Box<dyn Fn(Vec<String>) + Send + Sync>;

static HANDLER: OnceLock<Handler> = OnceLock::new();
static COMMANDS: OnceLock<Mutex<Sender<bool>>> = OnceLock::new();

/// The handler called for every URI list the desktop asks us to show. Installed once by the main app before the service
/// is activated.
pub fn install(handler: impl Fn(Vec<String>) + Send + Sync + 'static) {
    let _ = HANDLER.set(Box::new(handler));
}

/// Asking to own the name (`true`) or release it (`false`). The bus connection and object are created on the first call
/// and stay for the life of the process; the command thread only requests/releases the well-known name.
pub fn set_active(active: bool) {
    if !active && COMMANDS.get().is_none() {
        return;
    }
    let tx = COMMANDS.get_or_init(|| {
        let (tx, rx) = mpsc::channel();
        let _ = std::thread::Builder::new().name("rf-filemanager1".into()).spawn(move || run(rx));
        Mutex::new(tx)
    });
    let _ = tx.lock().unwrap().send(active);
}

struct FileManager1;

#[interface(name = "org.freedesktop.FileManager1")]
impl FileManager1 {
    fn show_folders(&self, uris: Vec<String>, _startup_id: String) {
        dispatch(uris);
    }

    fn show_items(&self, uris: Vec<String>, _startup_id: String) {
        dispatch(uris);
    }

    fn show_item_properties(&self, uris: Vec<String>, _startup_id: String) {
        dispatch(uris);
    }
}

fn dispatch(uris: Vec<String>) {
    if uris.is_empty() {
        return;
    }
    if let Some(handler) = HANDLER.get() {
        handler(uris);
    } else {
        log::warn!("file manager service: request before the main window handler was installed");
    }
}

fn run(rx: mpsc::Receiver<bool>) {
    let connection = match Connection::session() {
        Ok(connection) => connection,
        Err(e) => {
            log::warn!("file manager service: no session bus: {e}");
            return;
        }
    };
    if let Err(e) = connection.object_server().at(OBJECT_PATH, FileManager1) {
        log::warn!("file manager service: cannot export {OBJECT_PATH}: {e}");
        return;
    }
    let mut requested = false;
    while let Ok(active) = rx.recv() {
        if active {
            if requested {
                continue;
            }
            // Replace a service that allows replacement (for example another file manager left running), and queue behind
            // one that does not so we take over as soon as it exits.
            let flags = RequestNameFlags::AllowReplacement | RequestNameFlags::ReplaceExisting;
            match connection.request_name_with_flags(BUS_NAME, flags) {
                Ok(RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner) => {
                    requested = true;
                    log::info!("file manager service: owning {BUS_NAME}");
                }
                Ok(RequestNameReply::InQueue) => {
                    requested = true;
                    log::info!("file manager service: waiting for {BUS_NAME} to be released");
                }
                Ok(reply) => log::warn!("file manager service: could not own {BUS_NAME}: {reply}"),
                Err(e) => log::warn!("file manager service: requesting {BUS_NAME}: {e}"),
            }
        } else if requested {
            if let Err(e) = connection.release_name(BUS_NAME) {
                log::warn!("file manager service: releasing {BUS_NAME}: {e}");
            }
            requested = false;
        }
    }
}
