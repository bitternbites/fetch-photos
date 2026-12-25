//! Runs the MVU loop: one thread applies `core::update` to each message, a second
//! thread executes camera commands one at a time, and timers post messages later.
//! The app talks to it only through `dispatch` (UI messages) and `view_json`.

use crate::camera::{Camera, Options};
use crate::core::{self, Cmd, Entry, Model, Msg, UiMsg};
use crate::ptpip::{Error, PTPIP_PORT};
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

        let m2 = model.clone();
        let log2 = log.clone();
        let tx2 = tx.clone();
        let loop_thread = std::thread::Builder::new()
            .name("fetch-photos-update".into())
            .spawn(move || run_loop(rx, ctx, tx2, m2, log2, config, exec_thread))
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
) {
    while let Ok(ev) = rx.recv() {
        let msg = match ev {
            Event::Msg(m) => m,
            Event::Shutdown => break,
        };
        let (cmds, status) = {
            let mut m = guard(&model);
            let before = m.status.clone();
            let cmds = core::update(&mut m, msg);
            (cmds, (m.status != before).then(|| m.status.clone()))
        };
        if let Some(s) = status {
            push_log(&log, format!("status: {s}"));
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
                other => {
                    let _ = ctx.send(other);
                }
            }
        }
    }
    let _ = ctx.send(Cmd::Close);
    drop(ctx);
    if let Some(t) = exec_thread {
        let _ = t.join();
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
                Cmd::Thumb { op, handle } => self.thumb(op, handle),
                Cmd::Read { op, entry } => self.read(op, &entry),
                Cmd::After { .. } | Cmd::PersistSaved { .. } => {}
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
                        self.camera = Some(cam);
                        self.send(Msg::Opened { op, host, model });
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

    fn list(&mut self, op: u64) {
        let Some(cam) = self.camera.as_mut() else {
            return self.send(Msg::ListFailed { op, error: "沒有連線".into() });
        };
        let mut handles = match cam.list_handles() {
            Ok(h) => h,
            Err(e) => {
                self.close();
                return self.send(Msg::ListFailed { op, error: e.to_string() });
            }
        };
        handles.sort_unstable_by(|a, b| b.cmp(a));
        handles.dedup();
        let total = handles.len();
        let mut entries = Vec::with_capacity(total);
        for (i, h) in handles.into_iter().enumerate() {
            let cam = self.camera.as_mut().unwrap();
            match cam.object_info(h) {
                Ok(oi) if !oi.is_folder() => entries.push(Entry {
                    handle: h,
                    filename: oi.filename.clone(),
                    size: oi.compressed_size as u64,
                    size_known: oi.size_known(),
                    capture_date: oi.capture_date.clone(),
                }),
                Ok(_) => {}
                Err(Error::Io(e)) => {
                    self.close();
                    return self.send(Msg::ListFailed { op, error: e.to_string() });
                }
                Err(e) => self.note(format!("object info {h}: {e}")),
            }
            if i % 25 == 24 {
                self.send(Msg::ListProgress { op, entries: entries.clone(), done: i + 1, total });
            }
        }
        self.send(Msg::Listed { op, entries });
    }

    fn thumb(&mut self, op: u64, handle: u32) {
        let Some(cam) = self.camera.as_mut() else {
            return self.send(Msg::ThumbFailed { op, handle, error: "沒有連線".into(), link_lost: true });
        };
        match cam.thumb(handle) {
            Ok(bytes) => {
                {
                    let mut t = guard(&self.thumbs);
                    if t.len() > 1500 {
                        if let Some(k) = t.keys().next().copied() {
                            t.remove(&k);
                        }
                    }
                    t.insert(handle, bytes);
                }
                self.send(Msg::ThumbLoaded { op, handle });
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

    fn read(&mut self, op: u64, e: &Entry) {
        let part = partial_path(&self.config.data_dir, e);
        match self.read_once(e, &part) {
            Ok(Some(offset)) => self.send(Msg::Chunk { op, handle: e.handle, offset }),
            Ok(None) => self.send(Msg::Completed { op, handle: e.handle, path: part.to_string_lossy().into_owned() }),
            Err(error) => {
                self.close();
                self.send(Msg::ChunkFailed { op, handle: e.handle, error });
            }
        }
    }

    /// Appends one chunk. Ok(Some(offset)) = more to come, Ok(None) = file complete.
    fn read_once(&mut self, e: &Entry, part: &Path) -> Result<Option<u64>, String> {
        let mut offset = fs::metadata(part).map(|m| m.len()).unwrap_or(0);
        if e.size_known && offset > e.size {
            let _ = fs::remove_file(part);
            offset = 0;
        }
        if e.size_known && offset == e.size {
            return Ok(None);
        }
        let cam = self.camera.as_mut().ok_or("沒有連線")?;
        let chunk = cam.read_chunk(e.handle, offset, CHUNK).map_err(|x| x.to_string())?;
        if !chunk.is_empty() {
            let mut f = OpenOptions::new().create(true).append(true).open(part).map_err(|x| format!("無法寫入暫存檔：{x}"))?;
            f.write_all(&chunk).map_err(|x| format!("寫入失敗：{x}"))?;
            f.flush().map_err(|x| x.to_string())?;
            offset += chunk.len() as u64;
        }
        let eof = chunk.is_empty() || (e.size_known && offset >= e.size) || (!e.size_known && (chunk.len() as u32) < CHUNK);
        if !eof {
            return Ok(Some(offset));
        }
        if e.size_known && offset != e.size {
            return Err(format!("檔案大小不符（{offset} / {}）", e.size));
        }
        Ok(None)
    }
}
