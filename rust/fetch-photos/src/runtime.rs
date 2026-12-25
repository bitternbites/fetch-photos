//! Runs the MVU loop: one thread applies `core::update` to each message, a second
//! thread executes camera commands one at a time, and timers post messages later.
//! The app talks to it only through `dispatch` (UI messages) and `view_json`.

use crate::camera::{Camera, Options};
use crate::core::{self, Cmd, Entry, Model, Msg, UiMsg};
use crate::print_image;
use crate::ptpip::{Error, PTPIP_PORT};
use crate::selphy::{self, PrinterOptions};
use std::sync::atomic::{AtomicBool, Ordering};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::Duration;

pub const CHUNK: u32 = 3 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct Config {
    pub data_dir: PathBuf,
    pub guid: [u8; 16],
    pub name: String,
    pub port: u16,
    pub timeout: Duration,
    /// Multiplies every timer; tests use a small value.
    pub timer_scale: f64,
    pub printer: PrinterOptions,
}

impl Config {
    pub fn new(data_dir: impl Into<PathBuf>) -> Config {
        Config {
            data_dir: data_dir.into(),
            guid: Options::new("").guid,
            name: "Fetch Photos".into(),
            port: PTPIP_PORT,
            timeout: Duration::from_secs(20),
            timer_scale: 1.0,
            printer: PrinterOptions::default(),
        }
    }
}

enum Event {
    Msg(Msg),
    Shutdown,
}

type Thumbs = Arc<Mutex<HashMap<u32, Vec<u8>>>>;
type Log = Arc<Mutex<VecDeque<String>>>;

fn guard<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    match m.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    }
}

fn push_log(log: &Log, line: impl Into<String>) {
    let mut l = guard(log);
    l.push_back(line.into());
    while l.len() > 800 {
        l.pop_front();
    }
}

pub struct Engine {
    tx: Sender<Event>,
    model: Arc<Mutex<Model>>,
    thumbs: Thumbs,
    log: Log,
    loop_thread: Option<JoinHandle<()>>,
}

impl Engine {
    pub fn start(config: Config) -> Engine {
        let _ = fs::create_dir_all(config.data_dir.join("partial"));
        let model = Arc::new(Mutex::new(Model::new(load_saved(&config.data_dir))));
        let thumbs: Thumbs = Arc::default();
        let log: Log = Arc::default();
        let (tx, rx) = channel::<Event>();
        let (ctx, crx) = channel::<Cmd>();

        let exec = Executor { camera: None, config: config.clone(), tx: tx.clone(), thumbs: thumbs.clone(), log: log.clone() };
        let exec_thread = std::thread::Builder::new().name("fetch-photos-camera".into()).spawn(move || exec.run(crx)).ok();

        let (ptx, prx) = channel::<Cmd>();
        let cancel = Arc::new(AtomicBool::new(false));
        let printer = PrintExecutor { options: config.printer.clone(), tx: tx.clone(), log: log.clone(), cancel: cancel.clone() };
        let print_thread = std::thread::Builder::new().name("fetch-photos-print".into()).spawn(move || printer.run(prx)).ok();

        let m2 = model.clone();
        let log2 = log.clone();
        let tx2 = tx.clone();
        let loop_thread = std::thread::Builder::new()
            .name("fetch-photos-update".into())
            .spawn(move || run_loop(rx, ctx, tx2, m2, log2, config, exec_thread, Printing { tx: ptx, cancel, thread: print_thread }))
            .ok();
        Engine { tx, model, thumbs, log, loop_thread }
    }

    pub fn dispatch(&self, msg: UiMsg) {
        let _ = self.tx.send(Event::Msg(Msg::Ui(msg)));
    }

    /// Parses a UI message from JSON, e.g. `{"type":"download","handles":[33]}`.
    pub fn dispatch_json(&self, json: &str) -> Result<(), String> {
        let msg: UiMsg = serde_json::from_str(json).map_err(|e| e.to_string())?;
        self.dispatch(msg);
        Ok(())
    }

    pub fn view_json(&self, known_items_version: u64) -> String {
        let m = guard(&self.model);
        serde_json::to_string(&core::view(&m, known_items_version)).unwrap_or_else(|_| "{}".into())
    }

    pub fn with_model<T>(&self, f: impl FnOnce(&Model) -> T) -> T {
        f(&guard(&self.model))
    }

    pub fn thumb(&self, handle: u32) -> Option<Vec<u8>> {
        guard(&self.thumbs).get(&handle).cloned()
    }

    pub fn take_log(&self) -> Vec<String> {
        guard(&self.log).drain(..).collect()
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

fn run_loop(
    rx: Receiver<Event>,
    ctx: Sender<Cmd>,
    tx: Sender<Event>,
    model: Arc<Mutex<Model>>,
    log: Log,
    config: Config,
    exec_thread: Option<JoinHandle<()>>,
    printing: Printing,
) {
    while let Ok(ev) = rx.recv() {
        let msg = match ev {
            Event::Msg(m) => m,
            Event::Shutdown => break,
        };
        let (cmds, status, print_status) = {
            let mut m = guard(&model);
            let before = m.status.clone();
            let print_before = m.print.status.clone();
            let cmds = core::update(&mut m, msg);
            (cmds, (m.status != before).then(|| m.status.clone()), (m.print.status != print_before).then(|| m.print.status.clone()))
        };
        if let Some(s) = status {
            push_log(&log, format!("status: {s}"));
        }
        if let Some(s) = print_status {
            push_log(&log, format!("print: {s}"));
        }
        for c in cmds {
            match c {
                Cmd::After { ms, timer } => {
                    let tx = tx.clone();
                    let wait = Duration::from_millis((ms as f64 * config.timer_scale) as u64);
                    let _ = std::thread::Builder::new().name("fetch-photos-timer".into()).spawn(move || {
                        std::thread::sleep(wait);
                        let _ = tx.send(Event::Msg(timer.into_msg()));
                    });
                }
                Cmd::PersistSaved { key } => {
                    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(config.data_dir.join("saved.txt")) {
                        let _ = writeln!(f, "{key}");
                    }
                }
                Cmd::CancelPrint => printing.cancel.store(true, Ordering::Relaxed),
                c @ Cmd::Print { .. } => {
                    printing.cancel.store(false, Ordering::Relaxed);
                    let _ = printing.tx.send(c);
                }
                other => {
                    let _ = ctx.send(other);
                }
            }
        }
    }
    printing.cancel.store(true, Ordering::Relaxed);
    drop(printing.tx);
    if let Some(t) = printing.thread {
        let _ = t.join();
    }
    let _ = ctx.send(Cmd::Close);
    drop(ctx);
    if let Some(t) = exec_thread {
        let _ = t.join();
    }
}

/// The print thread's handle in the update loop.
struct Printing {
    tx: Sender<Cmd>,
    cancel: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

/// Prepares and prints photos on the SELPHY, one at a time, on its own thread so a
/// minute-long print never holds up the camera.
struct PrintExecutor {
    options: PrinterOptions,
    tx: Sender<Event>,
    log: Log,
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
        self.send(Msg::PrintStage { op, stage: PrintStage::Preparing });
        let jpeg = match fs::read(&file.path).map_err(|e| e.to_string()).and_then(|b| print_image::prepare(&b, paper, file.layout).map_err(|e| e.to_string())) {
            Ok(j) => j,
            Err(error) => {
                push_log(&self.log, format!("print {}: {error}", file.name));
                return self.send(Msg::PrintFailed { op, error, retry: false });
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
                push_log(&self.log, format!("printed {} on {model}", file.name));
                let _ = fs::remove_file(&file.path);
                self.send(Msg::Printed { op });
            }
            Err(e) => {
                push_log(&self.log, format!("print {} failed: {e:?}", file.name));
                let retry = e.retryable();
                let error = e.to_string();
                if matches!(e, selphy::PrintError::Cancelled) {
                    let _ = fs::remove_file(&file.path);
                }
                self.send(Msg::PrintFailed { op, error, retry });
            }
        }
    }
}

fn load_saved(dir: &Path) -> HashSet<String> {
    let mut set = HashSet::new();
    if let Ok(f) = File::open(dir.join("saved.txt")) {
        for line in BufReader::new(f).lines().map_while(|l| l.ok()) {
            if !line.is_empty() {
                set.insert(line);
            }
        }
    }
    set
}

fn safe_name(n: &str) -> String {
    n.chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' { c } else { '_' }).collect()
}

pub fn partial_path(dir: &Path, e: &Entry) -> PathBuf {
    dir.join("partial").join(format!("{}_{}_{}.part", e.handle, e.size, safe_name(&e.filename)))
}

/// Executes camera commands. It owns the only `Camera`.
struct Executor {
    camera: Option<Camera>,
    config: Config,
    tx: Sender<Event>,
    thumbs: Thumbs,
    log: Log,
}

impl Executor {
    fn send(&self, m: Msg) {
        let _ = self.tx.send(Event::Msg(m));
    }

    fn note(&self, s: impl Into<String>) {
        push_log(&self.log, s);
    }

    fn drain_camera_log(&mut self) {
        if let Some(c) = self.camera.as_mut() {
            for l in c.take_log() {
                push_log(&self.log, l);
            }
        }
    }

    fn close(&mut self) {
        self.drain_camera_log();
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
                Cmd::Delete { op, handle } => self.delete(op, handle),
                Cmd::After { .. } | Cmd::PersistSaved { .. } | Cmd::Print { .. } | Cmd::CancelPrint => {}
            }
            self.drain_camera_log();
        }
        self.close();
    }

    fn open(&mut self, op: u64, hosts: Vec<String>) {
        self.close();
        let mut tried: Vec<String> = Vec::new();
        let mut last = String::from("找不到相機");
        let mut candidates = hosts;
        if candidates.is_empty() {
            candidates.push("192.168.122.1".into());
        }
        for round in 0..2 {
            if round == 1 {
                match crate::ssdp::discover(Duration::from_secs(4)) {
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
                        self.send(Msg::Opened { op, host, model, can_delete });
                        return;
                    }
                    Err(e) => {
                        last = e.to_string();
                        self.note(format!("open {host} failed: {last}"));
                    }
                }
            }
        }
        self.send(Msg::OpenFailed { op, error: last });
    }

    /// Lists the object handles only; details are fetched per page with `info`.
    fn list(&mut self, op: u64) {
        let Some(cam) = self.camera.as_mut() else {
            return self.send(Msg::ListFailed { op, error: "沒有連線".into() });
        };
        match cam.list_handles() {
            Ok(mut handles) => {
                // Handles grow with each new file: newest first.
                handles.sort_unstable_by(|a, b| b.cmp(a));
                handles.dedup();
                self.send(Msg::Listed { op, handles });
            }
            Err(e) => {
                self.close();
                self.send(Msg::ListFailed { op, error: e.to_string() });
            }
        }
    }

    fn info(&mut self, op: u64, handles: Vec<u32>) {
        let mut entries = Vec::with_capacity(handles.len());
        let mut skipped = Vec::new();
        for h in handles {
            let Some(cam) = self.camera.as_mut() else {
                return self.send(Msg::InfoFailed { op, error: "沒有連線".into() });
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
                Err(Error::Io(e)) => {
                    self.close();
                    // Keep what was read before the link dropped.
                    if !entries.is_empty() {
                        self.send(Msg::Infos { op: 0, entries: std::mem::take(&mut entries), skipped: std::mem::take(&mut skipped) });
                    }
                    return self.send(Msg::InfoFailed { op, error: e.to_string() });
                }
                Err(e) => {
                    self.note(format!("object info {h}: {e}"));
                    skipped.push(h);
                }
            }
        }
        self.send(Msg::Infos { op, entries, skipped });
    }

    fn thumb(&mut self, op: u64, handle: u32) {
        let Some(cam) = self.camera.as_mut() else {
            return self.send(Msg::ThumbFailed { op, handle, error: "沒有連線".into(), link_lost: true });
        };
        match cam.thumb(handle) {
            Ok(bytes) => {
                let hash = {
                    let mut t = guard(&self.thumbs);
                    if t.len() > 1500 {
                        if let Some(k) = t.keys().next().copied() {
                            t.remove(&k);
                        }
                    }
                    let hash = crate::similar::thumb_hash(&bytes);
                    t.insert(handle, bytes);
                    hash
                };
                self.send(Msg::ThumbLoaded { op, handle, hash });
            }
            Err(e) => {
                let link_lost = matches!(e, Error::Io(_));
                if link_lost {
                    self.close();
                }
                self.send(Msg::ThumbFailed { op, handle, error: e.to_string(), link_lost });
            }
        }
    }

    fn delete(&mut self, op: u64, handle: u32) {
        use crate::ptp::rc;
        let Some(cam) = self.camera.as_mut() else {
            return self.send(Msg::DeleteFailed { op, handle, error: "沒有連線".into(), link_lost: true, refused_all: false });
        };
        match cam.delete(handle) {
            Ok(()) => {
                guard(&self.thumbs).remove(&handle);
                self.send(Msg::Deleted { op, handle });
            }
            Err(Error::Response { code, .. }) => {
                let refused_all = matches!(code, rc::OPERATION_NOT_SUPPORTED | rc::ACCESS_DENIED | rc::STORE_READ_ONLY);
                let why = match code {
                    rc::OBJECT_WRITE_PROTECTED => "檔案有保護".to_string(),
                    rc::OPERATION_NOT_SUPPORTED => "相機不支援刪除".to_string(),
                    rc::ACCESS_DENIED | rc::STORE_READ_ONLY => "相機不允許刪除".to_string(),
                    c => format!("相機拒絕（0x{c:04X}）"),
                };
                self.send(Msg::DeleteFailed { op, handle, error: why, link_lost: false, refused_all });
            }
            Err(e) => {
                let link_lost = matches!(e, Error::Io(_));
                if link_lost {
                    self.close();
                }
                self.send(Msg::DeleteFailed { op, handle, error: e.to_string(), link_lost, refused_all: false });
            }
        }
    }

    fn read(&mut self, op: u64, e: &Entry) {
        let part = partial_path(&self.config.data_dir, e);
        match self.read_once(e, &part) {
            Ok(Some(offset)) => self.send(Msg::Chunk { op, handle: e.handle, offset }),
            Ok(None) => self.send(Msg::Completed { op, handle: e.handle, path: part.to_string_lossy().into_owned() }),
            Err((error, link_lost)) => {
                self.note(format!("read {} failed: {error}", e.filename));
                if link_lost {
                    self.close();
                }
                self.send(Msg::ChunkFailed { op, handle: e.handle, error, link_lost });
            }
        }
    }

    /// Appends one chunk. Ok(Some(offset)) = more to come, Ok(None) = file complete.
    /// An error says whether the link was lost (worth reconnecting and retrying).
    fn read_once(&mut self, e: &Entry, part: &Path) -> Result<Option<u64>, (String, bool)> {
        let mut offset = fs::metadata(part).map(|m| m.len()).unwrap_or(0);
        if e.size_known && offset > e.size {
            let _ = fs::remove_file(part);
            offset = 0;
        }
        if e.size_known && offset == e.size {
            return Ok(None);
        }
        let cam = self.camera.as_mut().ok_or(("沒有連線".to_string(), true))?;
        let size = e.size_known.then_some(e.size);
        let chunk = cam.read_chunk(e.handle, offset, CHUNK, size).map_err(|x| {
            let lost = matches!(x, Error::Io(_));
            (describe_read_error(&x, &e.filename), lost)
        })?;
        if !chunk.is_empty() {
            let mut f = OpenOptions::new()
                .create(true)
                .append(true)
                .open(part)
                .map_err(|x| (format!("無法寫入暫存檔：{x}"), false))?;
            f.write_all(&chunk).map_err(|x| (format!("寫入失敗：{x}"), false))?;
            f.flush().map_err(|x| (x.to_string(), false))?;
            offset += chunk.len() as u64;
        }
        let eof = chunk.is_empty() || (e.size_known && offset >= e.size) || (!e.size_known && (chunk.len() as u32) < CHUNK);
        if !eof {
            return Ok(Some(offset));
        }
        if e.size_known && offset != e.size {
            return Err((format!("檔案大小不符（{offset} / {}）", e.size), false));
        }
        Ok(None)
    }
}

/// A short reason for the status line; the log keeps the codes.
fn describe_read_error(e: &Error, filename: &str) -> String {
    match e {
        Error::Io(x) => format!("連線中斷（{x}）"),
        Error::Response { op, code } => {
            let raw = filename.to_ascii_uppercase().ends_with(".ARW");
            let hint = if raw { "，這台相機的手機傳輸可能不提供 RAW 檔" } else { "" };
            format!("相機拒絕傳送（0x{op:04X} 回應 0x{code:04X}）{hint}")
        }
        other => other.to_string(),
    }
}
