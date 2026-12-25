//! Runs the MVU loop. One thread applies `core::update` to each message, a
//! camera thread and a print thread run the commands, and timers post
//! messages later. The app reaches it only through `dispatch` and `view_json`.

use crate::camera::{Camera, Options};
use crate::core::{self, Cmd, Entry, Model, Msg, UiMsg};
use crate::print_image;
use crate::ptpip::{Error, PTPIP_PORT};
use crate::selphy::{self, PrinterOptions};
use crate::text;
use crate::text::Text;
use log::{debug, error, info, warn};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::Duration;

/// Bytes read from the camera per command.
pub const CHUNK: u32 = 3 * 1024 * 1024;
/// The camera's usual address on its own Wi-Fi, tried when the app knows none.
const DEFAULT_HOST: &str = "192.168.122.1";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
const DISCOVER_TIMEOUT: Duration = Duration::from_secs(4);
/// Thumbnails kept in memory before the lowest handles are dropped.
const KEPT_THUMBS: usize = 1500;
const SAVED: KeyList = KeyList {
    file: "saved.txt",
    name: "saved list",
};
const HIDDEN: KeyList = KeyList {
    file: "hidden.txt",
    name: "hidden list",
};
const PREVIEW_DIR: &str = "preview";

/// Engine settings. `data_home` holds the partial downloads and the saved
/// list, and `timer_scale` multiplies every timer so tests can run fast.
#[derive(Debug, Clone)]
pub struct Config {
    pub data_home: PathBuf,
    pub guid: [u8; 16],
    pub name: String,
    pub port: u16,
    pub timeout: Duration,
    pub timer_scale: f64,
    pub printer: PrinterOptions,
}

impl Config {
    pub fn new(data_home: impl AsRef<Path>) -> Config {
        Config {
            data_home: data_home.as_ref().to_path_buf(),
            guid: Options::new("").guid,
            name: "Fetch Photos".into(),
            port: PTPIP_PORT,
            timeout: CONNECT_TIMEOUT,
            timer_scale: 1.0,
            printer: PrinterOptions::default(),
        }
    }
}

enum Event {
    Msg(Msg),
    Shutdown,
}

type Thumbs = Arc<Mutex<BTreeMap<u32, Vec<u8>>>>;

pub struct Engine {
    tx: Sender<Event>,
    model: Arc<Mutex<Model>>,
    thumbs: Thumbs,
    loop_thread: Option<JoinHandle<()>>,
}

impl Engine {
    pub fn start(config: Config) -> Engine {
        crate::applog::install(false);
        info!("Engine started, version {}", env!("CARGO_PKG_VERSION"));
        if let Err(error) = fs::create_dir_all(config.data_home.join("partial")) {
            error!("Failed to create the download folder due to {error}");
        }
        if let Err(error) = fs::create_dir_all(config.data_home.join(PREVIEW_DIR)) {
            error!("Failed to create the preview folder due to {error}");
        }
        let mut model = Model::new(load_keys(&config.data_home, SAVED));
        model.hidden = load_keys(&config.data_home, HIDDEN);
        let model = Arc::new(Mutex::new(model));
        let thumbs: Thumbs = Arc::default();
        let (tx, rx) = channel::<Event>();
        let (ctx, crx) = channel::<Cmd>();

        let exec = Executor {
            camera: None,
            config: config.clone(),
            tx: tx.clone(),
            thumbs: thumbs.clone(),
        };
        let exec_thread = std::thread::Builder::new()
            .name("fetch-photos-camera".into())
            .spawn(move || exec.run(crx))
            .ok();

        let (ptx, prx) = channel::<Cmd>();
        let cancel = Arc::new(AtomicBool::new(false));
        let printer = PrintExecutor {
            options: config.printer.clone(),
            tx: tx.clone(),
            cancel: cancel.clone(),
        };
        let print_thread = std::thread::Builder::new()
            .name("fetch-photos-print".into())
            .spawn(move || printer.run(prx))
            .ok();

        let update = UpdateLoop {
            ctx,
            tx: tx.clone(),
            model: model.clone(),
            config,
            exec_thread,
            printing: Printing {
                tx: ptx,
                cancel,
                thread: print_thread,
            },
        };
        let loop_thread = std::thread::Builder::new()
            .name("fetch-photos-update".into())
            .spawn(move || update.run(rx))
            .ok();
        Engine {
            tx,
            model,
            thumbs,
            loop_thread,
        }
    }

    pub fn dispatch(&self, msg: UiMsg) {
        let _ = self.tx.send(Event::Msg(Msg::Ui(msg)));
    }

    /// Parses a UI message from JSON such as `{"type":"download","handles":[33]}`.
    pub fn dispatch_json(&self, json: &str) -> Result<(), String> {
        let msg: UiMsg = serde_json::from_str(json).map_err(|e| e.to_string())?;
        self.dispatch(msg);
        Ok(())
    }

    pub fn view_json(&self, known_items_version: u64) -> String {
        let m = guard(&self.model);
        serde_json::to_string(&core::view(&m, known_items_version))
            .expect("the view must be serializable")
    }

    pub fn with_model<T>(&self, f: impl FnOnce(&Model) -> T) -> T {
        f(&guard(&self.model))
    }

    pub fn thumb(&self, handle: u32) -> Option<Vec<u8>> {
        guard(&self.thumbs).get(&handle).cloned()
    }

    /// Returns the log lines written since the last call.
    pub fn take_log(&self) -> Vec<String> {
        crate::applog::take()
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        let _ = self.tx.send(Event::Shutdown);
        if let Some(t) = self.loop_thread.take() {
            let _ = t.join();
        }
    }
}

/// The update thread. It sends camera commands to `ctx` and print commands to
/// `printing`, and stops both threads when it ends.
struct UpdateLoop {
    ctx: Sender<Cmd>,
    tx: Sender<Event>,
    model: Arc<Mutex<Model>>,
    config: Config,
    exec_thread: Option<JoinHandle<()>>,
    printing: Printing,
}

impl UpdateLoop {
    fn run(self, rx: Receiver<Event>) {
        while let Ok(Event::Msg(msg)) = rx.recv() {
            let (cmds, status, print_status) = {
                let mut m = guard(&self.model);
                let before = m.status.clone();
                let print_before = m.print.status.clone();
                let cmds = core::update(&mut m, msg);
                // The saved list is written before the lock is released, so
                // whoever sees a file as saved can count on the list on disk.
                if cmds.contains(&Cmd::PersistSaved) {
                    save_keys(&self.config.data_home, SAVED, &m.saved);
                }
                if cmds.contains(&Cmd::PersistHidden) {
                    info!("Hidden list now holds {} files", m.hidden.len());
                    save_keys(&self.config.data_home, HIDDEN, &m.hidden);
                }
                (
                    cmds,
                    (m.status != before).then(|| m.status.clone()),
                    (m.print.status != print_before).then(|| m.print.status.clone()),
                )
            };
            if let Some(s) = status {
                info!("Status changed to {s}");
            }
            if let Some(s) = print_status {
                info!("Print status changed to {s}");
            }
            for c in cmds {
                match c {
                    Cmd::After { delay, timer } => {
                        let tx = self.tx.clone();
                        let wait = delay.mul_f64(self.config.timer_scale);
                        let _ = std::thread::Builder::new()
                            .name("fetch-photos-timer".into())
                            .spawn(move || {
                                std::thread::sleep(wait);
                                let _ = tx.send(Event::Msg(timer.into_msg()));
                            });
                    }
                    Cmd::PersistSaved | Cmd::PersistHidden => {}
                    Cmd::CancelPrint => self.printing.cancel.store(true, Ordering::Relaxed),
                    c @ Cmd::Print { .. } => {
                        self.printing.cancel.store(false, Ordering::Relaxed);
                        let _ = self.printing.tx.send(c);
                    }
                    other => {
                        let _ = self.ctx.send(other);
                    }
                }
            }
        }
        self.printing.cancel.store(true, Ordering::Relaxed);
        drop(self.printing.tx);
        if let Some(t) = self.printing.thread {
            let _ = t.join();
        }
        let _ = self.ctx.send(Cmd::Close);
        drop(self.ctx);
        if let Some(t) = self.exec_thread {
            let _ = t.join();
        }
    }
}

/// The print thread as the update loop sees it.
struct Printing {
    tx: Sender<Cmd>,
    cancel: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

/// Prepares and prints photos on the SELPHY one at a time. It has its own
/// thread so that a minute-long print never holds up the camera.
struct PrintExecutor {
    options: PrinterOptions,
    tx: Sender<Event>,
    cancel: Arc<AtomicBool>,
}

impl PrintExecutor {
    fn send(&self, m: Msg) {
        let _ = self.tx.send(Event::Msg(m));
    }

    fn run(self, rx: Receiver<Cmd>) {
        while let Ok(cmd) = rx.recv() {
            if let Cmd::Print { op, file, paper } = cmd {
                self.print(op, &file, paper);
            }
        }
    }

    fn print(&self, op: u64, file: &core::PrintFile, paper: print_image::Paper) {
        use core::PrintStage;
        self.send(Msg::PrintStage {
            op,
            stage: PrintStage::Preparing,
        });
        let jpeg = match fs::read(&file.path)
            .map_err(print_image::PrepareError::from)
            .and_then(|b| print_image::prepare(&b, paper, file.layout))
        {
            Ok(j) => j,
            Err(e) => {
                error!("Failed to prepare {} for printing due to {e}", file.name);
                return self.send(Msg::PrintFailed {
                    op,
                    error: e.text(),
                    retry: false,
                });
            }
        };
        let mut progress = |s: selphy::Stage| {
            let stage = match s {
                selphy::Stage::Connecting => PrintStage::Connecting,
                selphy::Stage::RemoveSheet => PrintStage::RemoveSheet,
                selphy::Stage::Sending(p) => PrintStage::Sending(p),
                selphy::Stage::Printing => PrintStage::Printing,
            };
            self.send(Msg::PrintStage { op, stage });
        };
        match selphy::print_jpeg(&self.options, &jpeg, paper, &self.cancel, &mut progress) {
            Ok(model) => {
                info!("Printed {} on {model}", file.name);
                remove_print_copy(&file.path);
                self.send(Msg::Printed { op });
            }
            Err(e) => {
                let retry = e.retryable();
                match &e {
                    selphy::PrintError::Cancelled => {
                        info!("Print of {} cancelled", file.name);
                        remove_print_copy(&file.path);
                    }
                    // The core retries a retryable failure a few times and then
                    // reports it to the user.
                    _ if retry => warn!("Failed to print {} due to {e}, retrying", file.name),
                    _ => error!("Failed to print {} due to {e}", file.name),
                }
                let error = e.text();
                self.send(Msg::PrintFailed { op, error, retry });
            }
        }
    }
}

/// Runs camera commands. It owns the only `Camera`.
struct Executor {
    camera: Option<Camera>,
    config: Config,
    tx: Sender<Event>,
    thumbs: Thumbs,
}

impl Executor {
    fn send(&self, m: Msg) {
        let _ = self.tx.send(Event::Msg(m));
    }

    fn close(&mut self) {
        if let Some(c) = self.camera.take() {
            c.close();
        }
    }

    fn run(mut self, rx: Receiver<Cmd>) {
        while let Ok(cmd) = rx.recv() {
            match cmd {
                Cmd::Open { op, hosts } => self.open(op, hosts),
                Cmd::Close => self.close(),
                Cmd::List { op } => self.list(op),
                Cmd::Info { op, handles } => self.info(op, handles),
                Cmd::Thumb { op, handle } => self.thumb(op, handle),
                Cmd::Read { op, entry } => self.read(op, &entry),
                Cmd::Preview { op, entry } => self.preview(op, &entry),
                Cmd::Delete { op, handle } => self.delete(op, handle),
                Cmd::After { .. }
                | Cmd::PersistSaved
                | Cmd::PersistHidden
                | Cmd::Print { .. }
                | Cmd::CancelPrint => {}
            }
        }
        self.close();
    }

    fn open(&mut self, op: u64, hosts: Vec<String>) {
        self.close();
        let mut tried: Vec<String> = Vec::new();
        let mut last = text!("camera_not_found");
        let mut candidates = hosts;
        if candidates.is_empty() {
            candidates.push(DEFAULT_HOST.into());
        }
        for round in 0..2 {
            // The second round asks the network where the camera is.
            if round == 1 {
                match crate::ssdp::discover(DISCOVER_TIMEOUT) {
                    Ok(Some(h)) if !tried.contains(&h) => candidates = vec![h],
                    _ => break,
                }
            }
            for host in std::mem::take(&mut candidates) {
                tried.push(host.clone());
                let mut opts = Options::new(&host);
                opts.port = self.config.port;
                opts.guid = self.config.guid;
                opts.name = self.config.name.clone();
                opts.timeout = self.config.timeout;
                match Camera::open(&opts) {
                    Ok(cam) => {
                        let model = cam.model();
                        let can_delete = cam.can_delete();
                        self.camera = Some(cam);
                        self.send(Msg::Opened {
                            op,
                            host,
                            model,
                            can_delete,
                        });
                        return;
                    }
                    Err(e) => {
                        warn!("Failed to open the camera at {host} due to {e}, skipped");
                        last = camera_error(&e);
                    }
                }
            }
        }
        self.send(Msg::OpenFailed { op, error: last });
    }

    /// Lists the object handles only, since details are read per page.
    fn list(&mut self, op: u64) {
        let Some(cam) = self.camera.as_mut() else {
            return self.send(Msg::ListFailed {
                op,
                error: text!("not_connected"),
            });
        };
        match cam.list_handles() {
            Ok(mut handles) => {
                // Handles grow with each new file, so this puts the newest first.
                handles.sort_unstable_by(|a, b| b.cmp(a));
                handles.dedup();
                self.send(Msg::Listed { op, handles });
            }
            Err(e) => {
                self.close();
                self.send(Msg::ListFailed {
                    op,
                    error: camera_error(&e),
                });
            }
        }
    }

    fn info(&mut self, op: u64, handles: Vec<u32>) {
        let mut entries = Vec::with_capacity(handles.len());
        let mut skipped = Vec::new();
        for h in handles {
            let Some(cam) = self.camera.as_mut() else {
                return self.send(Msg::InfoFailed {
                    op,
                    error: text!("not_connected"),
                });
            };
            match cam.object_info(h) {
                Ok(oi) if !oi.is_folder() => entries.push(Entry {
                    handle: h,
                    filename: oi.filename.clone(),
                    size: oi.compressed_size as u64,
                    size_known: oi.size_known(),
                    capture_date: oi.capture_date.clone(),
                }),
                Ok(_) => skipped.push(h),
                Err(e @ Error::Io(_)) => {
                    self.close();
                    // What was read before the link dropped is kept.
                    if !entries.is_empty() {
                        self.send(Msg::Infos {
                            op: 0,
                            entries: std::mem::take(&mut entries),
                            skipped: std::mem::take(&mut skipped),
                        });
                    }
                    return self.send(Msg::InfoFailed {
                        op,
                        error: camera_error(&e),
                    });
                }
                Err(e) => {
                    warn!("Failed to read details of file {h} due to {e}, skipped");
                    skipped.push(h);
                }
            }
        }
        self.send(Msg::Infos {
            op,
            entries,
            skipped,
        });
    }

    fn thumb(&mut self, op: u64, handle: u32) {
        let Some(cam) = self.camera.as_mut() else {
            return self.send(Msg::ThumbFailed {
                op,
                handle,
                error: text!("not_connected"),
                link_lost: true,
            });
        };
        match cam.thumb(handle) {
            Ok(bytes) => {
                let hash = crate::similar::thumb_hash(&bytes);
                {
                    let mut t = guard(&self.thumbs);
                    if t.len() >= KEPT_THUMBS {
                        t.pop_first();
                    }
                    t.insert(handle, bytes);
                }
                self.send(Msg::ThumbLoaded { op, handle, hash });
            }
            Err(e) => {
                let link_lost = matches!(e, Error::Io(_));
                if link_lost {
                    self.close();
                }
                debug!("Camera gave no thumbnail for {handle} due to {e}");
                self.send(Msg::ThumbFailed {
                    op,
                    handle,
                    error: camera_error(&e),
                    link_lost,
                });
            }
        }
    }

    fn delete(&mut self, op: u64, handle: u32) {
        use crate::ptp::rc;
        let Some(cam) = self.camera.as_mut() else {
            return self.send(Msg::DeleteFailed {
                op,
                handle,
                error: text!("not_connected"),
                link_lost: true,
                refused_all: false,
            });
        };
        match cam.delete(handle) {
            Ok(()) => {
                info!("Deleted file {handle} on the camera");
                guard(&self.thumbs).remove(&handle);
                self.send(Msg::Deleted { op, handle });
            }
            Err(Error::Response { code, .. }) => {
                warn!("Failed to delete file {handle} due to response 0x{code:04X}, skipped");
                let refused_all = matches!(
                    code,
                    rc::OPERATION_NOT_SUPPORTED | rc::ACCESS_DENIED | rc::STORE_READ_ONLY
                );
                let why = match code {
                    rc::OBJECT_WRITE_PROTECTED => text!("delete_protected"),
                    rc::OPERATION_NOT_SUPPORTED => text!("delete_unsupported"),
                    rc::ACCESS_DENIED | rc::STORE_READ_ONLY => text!("delete_denied"),
                    c => text!("delete_refused", format!("0x{c:04X}")),
                };
                self.send(Msg::DeleteFailed {
                    op,
                    handle,
                    error: why,
                    link_lost: false,
                    refused_all,
                });
            }
            Err(e) => {
                warn!("Failed to delete file {handle} due to {e}, aborted");
                let link_lost = matches!(e, Error::Io(_));
                if link_lost {
                    self.close();
                }
                self.send(Msg::DeleteFailed {
                    op,
                    handle,
                    error: camera_error(&e),
                    link_lost,
                    refused_all: false,
                });
            }
        }
    }

    fn read(&mut self, op: u64, e: &Entry) {
        let part = partial_path(&self.config.data_home, e);
        match self.read_once(e, &part) {
            Ok(Some(offset)) => self.send(Msg::Chunk {
                op,
                handle: e.handle,
                offset,
            }),
            Ok(None) => self.send(Msg::Completed {
                op,
                handle: e.handle,
                path: part.to_string_lossy().into_owned(),
            }),
            Err(ReadError::Camera { error, link_lost }) => {
                // The core retries a lost link and fails a refused file.
                if link_lost {
                    warn!("Failed to read {} due to {error}, retrying", e.filename);
                    self.close();
                } else {
                    warn!("Failed to read {} due to {error}, skipped", e.filename);
                }
                let error = describe_read_error(&error, &e.filename);
                self.send(Msg::ChunkFailed {
                    op,
                    handle: e.handle,
                    error,
                    link_lost,
                });
            }
            Err(ReadError::Local(error)) => {
                error!("Failed to store {} due to {error}", e.filename);
                self.send(Msg::ChunkFailed {
                    op,
                    handle: e.handle,
                    error,
                    link_lost: false,
                });
            }
        }
    }

    /// Reads the photo shown large into the preview folder, which keeps only
    /// that one file.
    fn preview(&mut self, op: u64, e: &Entry) {
        let path = preview_path(&self.config.data_home, e);
        let dir = self.config.data_home.join(PREVIEW_DIR);
        if let (false, Ok(old)) = (path.exists(), fs::read_dir(&dir)) {
            for file in old.flatten() {
                if let Err(error) = fs::remove_file(file.path()) {
                    warn!("Failed to remove an old preview due to {error}, ignored");
                }
            }
        }
        match self.read_once(e, &path) {
            Ok(Some(offset)) => self.send(Msg::PreviewChunk {
                op,
                handle: e.handle,
                offset,
            }),
            Ok(None) => self.send(Msg::PreviewReady {
                op,
                handle: e.handle,
                path: path.to_string_lossy().into_owned(),
            }),
            Err(ReadError::Camera { error, link_lost }) => {
                if link_lost {
                    warn!("Failed to preview {} due to {error}, retrying", e.filename);
                    self.close();
                } else {
                    warn!("Failed to preview {} due to {error}, skipped", e.filename);
                }
                self.send(Msg::PreviewFailed {
                    op,
                    handle: e.handle,
                    error: describe_read_error(&error, &e.filename),
                    link_lost,
                });
            }
            Err(ReadError::Local(error)) => {
                error!(
                    "Failed to store the preview of {} due to {error}",
                    e.filename
                );
                self.send(Msg::PreviewFailed {
                    op,
                    handle: e.handle,
                    error,
                    link_lost: false,
                });
            }
        }
    }

    /// Appends one chunk to `part`. It returns the new offset while more is to
    /// come and `None` once the file is complete.
    fn read_once(&mut self, e: &Entry, part: &Path) -> Result<Option<u64>, ReadError> {
        let mut offset = fs::metadata(part).map(|m| m.len()).unwrap_or(0);
        if e.size_known && offset > e.size {
            if let Err(error) = fs::remove_file(part) {
                return Err(ReadError::Local(text!(
                    "temp_remove_failed",
                    error.to_string()
                )));
            }
            offset = 0;
        }
        if e.size_known && offset == e.size {
            return Ok(None);
        }
        let Some(cam) = self.camera.as_mut() else {
            return Err(ReadError::Camera {
                error: Error::Protocol("not connected".into()),
                link_lost: true,
            });
        };
        let size = e.size_known.then_some(e.size);
        let chunk = cam
            .read_chunk(e.handle, offset, CHUNK, size)
            .map_err(|error| ReadError::Camera {
                link_lost: matches!(error, Error::Io(_)),
                error,
            })?;
        if !chunk.is_empty() {
            let mut f = OpenOptions::new()
                .create(true)
                .append(true)
                .open(part)
                .map_err(|x| ReadError::Local(text!("temp_open_failed", x.to_string())))?;
            f.write_all(&chunk)
                .and_then(|()| f.flush())
                .map_err(|x| ReadError::Local(text!("temp_write_failed", x.to_string())))?;
            offset += chunk.len() as u64;
        }
        let eof = chunk.is_empty()
            || (e.size_known && offset >= e.size)
            || (!e.size_known && (chunk.len() as u32) < CHUNK);
        if !eof {
            return Ok(Some(offset));
        }
        if e.size_known && offset != e.size {
            return Err(ReadError::Camera {
                error: Error::Protocol(format!("size mismatch ({offset} of {})", e.size)),
                link_lost: false,
            });
        }
        Ok(None)
    }
}

/// Why a chunk was not stored. A camera error says whether the link was lost,
/// which makes reconnecting worth it, and a local error is the phone's storage.
/// A list of file keys kept in `file` under the data folder, called `name` in
/// the log.
#[derive(Debug, Clone, Copy)]
struct KeyList {
    file: &'static str,
    name: &'static str,
}

enum ReadError {
    Camera { error: Error, link_lost: bool },
    Local(Text),
}

fn guard<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// Reads a list of file keys, such as the files already in the gallery or
/// the hidden ones. A missing or unreadable list starts empty.
fn load_keys(data_home: &Path, list: KeyList) -> BTreeSet<String> {
    try_load_keys(data_home, list)
        .inspect_err(|error| warn!("Failed to load the {} due to {error}, skipped", list.name))
        .unwrap_or_default()
}

fn try_load_keys(data_home: &Path, list: KeyList) -> io::Result<BTreeSet<String>> {
    let text = match fs::read_to_string(data_home.join(list.file)) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(BTreeSet::new()),
        other => other?,
    };
    Ok(text
        .lines()
        .filter(|l| !l.is_empty())
        .map(String::from)
        .collect())
}

/// Writes a list of file keys atomically, so a crash never leaves half a list.
fn save_keys(data_home: &Path, list: KeyList, keys: &BTreeSet<String>) {
    if let Err(error) = try_save_keys(data_home, list, keys) {
        error!("Failed to save the {} due to {error}", list.name);
    }
}

fn try_save_keys(data_home: &Path, list: KeyList, keys: &BTreeSet<String>) -> io::Result<()> {
    let temp = data_home.join(format!("{}.tmp", list.file));
    let mut f = File::create(&temp)?;
    for key in keys {
        writeln!(f, "{key}")?;
    }
    f.sync_all()?;
    fs::rename(&temp, data_home.join(list.file))?;
    File::open(data_home)?.sync_all()
}

fn remove_print_copy(path: &str) {
    if let Err(error) = fs::remove_file(path) {
        error!("Failed to remove the print copy {path} due to {error}");
    }
}

pub fn partial_path(data_home: impl AsRef<Path>, e: &Entry) -> PathBuf {
    data_home
        .as_ref()
        .join("partial")
        .join(format!("{}.part", stored_name(e)))
}

/// The preview file of `e`, named like its partial download.
pub fn preview_path(data_home: impl AsRef<Path>, e: &Entry) -> PathBuf {
    data_home
        .as_ref()
        .join(PREVIEW_DIR)
        .join(format!("{}.jpg", stored_name(e)))
}

/// Names a local copy of `e` by handle, size and the file name with anything
/// unusual replaced, so it is unique and safe on any file system.
fn stored_name(e: &Entry) -> String {
    let safe: String = e
        .filename
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!("{}_{}_{safe}", e.handle, e.size)
}

/// Gives a short reason for the status line, while the log keeps the codes.
fn describe_read_error(e: &Error, filename: &str) -> Text {
    match e {
        Error::Response { op, code } if filename.to_ascii_uppercase().ends_with(".ARW") => text!(
            "camera_refused_raw",
            format!("0x{op:04X}"),
            format!("0x{code:04X}")
        ),
        other => camera_error(other),
    }
}

/// Says what went wrong with the camera, keeping its codes and system errors
/// as they are.
fn camera_error(e: &Error) -> Text {
    match e {
        Error::Io(x) => text!("link_lost", x.to_string()),
        Error::Response { op, code } => text!(
            "camera_refused",
            format!("0x{op:04X}"),
            format!("0x{code:04X}")
        ),
        other => text!("camera_error", other.to_string()),
    }
}
