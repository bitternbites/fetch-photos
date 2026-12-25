//! The app's logic as Model-View-Update.
//!
//! `update(&mut Model, Msg) -> Vec<Cmd>` is deterministic and does no I/O: every
//! state change of the app happens here. Camera work and timers are `Cmd`s that the
//! runtime executes; their results come back as `Msg`s. Only one camera command is
//! in flight at a time, and `schedule` decides which one runs next (connect, list,
//! downloads before thumbnails).

use serde::{Deserialize, Serialize};
use std::collections::{HashSet, VecDeque};

pub const MAX_ATTEMPTS: u32 = 8;
pub const MAX_OPEN_FAILURES: u32 = 3;
pub const NETWORK_WAIT_MS: u64 = 30_000;
pub const RETRY_BASE_MS: u64 = 1500;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub handle: u32,
    pub filename: String,
    pub size: u64,
    pub size_known: bool,
    pub capture_date: String,
}

impl Entry {
    pub fn key(&self) -> String {
        format!("{}|{}", self.filename, self.size)
    }
}

/// A complete file waiting for the app to move it into the gallery.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Finished {
    pub filename: String,
    pub path: String,
    pub key: String,
}

/// Messages the app sends (JSON with a "type" field).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum UiMsg {
    Connect {
        #[serde(default)]
        hosts: Vec<String>,
    },
    Disconnect,
    Refresh,
    Download {
        handles: Vec<u32>,
    },
    Cancel,
    /// The camera's Wi-Fi became usable (with candidate addresses) or was lost.
    Network {
        ready: bool,
        #[serde(default)]
        hosts: Vec<String>,
    },
    GallerySaved {
        key: String,
    },
    GalleryFailed {
        key: String,
        error: String,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Msg {
    Ui(UiMsg),
    Opened { op: u64, host: String, model: String },
    OpenFailed { op: u64, error: String },
    ListProgress { op: u64, entries: Vec<Entry>, done: usize, total: usize },
    Listed { op: u64, entries: Vec<Entry> },
    ListFailed { op: u64, error: String },
    ThumbLoaded { op: u64, handle: u32 },
    ThumbFailed { op: u64, handle: u32, error: String, link_lost: bool },
    Chunk { op: u64, handle: u32, offset: u64 },
    Completed { op: u64, handle: u32, path: String },
    ChunkFailed { op: u64, handle: u32, error: String },
    RetryDue { token: u64 },
    NetworkTimeout { token: u64 },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Timer {
    Retry(u64),
    NetworkTimeout(u64),
}

impl Timer {
    pub fn into_msg(self) -> Msg {
        match self {
            Timer::Retry(token) => Msg::RetryDue { token },
            Timer::NetworkTimeout(token) => Msg::NetworkTimeout { token },
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Cmd {
    Open { op: u64, hosts: Vec<String> },
    Close,
    List { op: u64 },
    Thumb { op: u64, handle: u32 },
    /// Read the next chunk of `entry`, appending to its partial file.
    Read { op: u64, entry: Entry },
    After { ms: u64, timer: Timer },
    PersistSaved { key: String },
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Active {
    pub handle: u32,
    pub offset: u64,
    pub attempt: u32,
}

#[derive(Debug, Clone, Default)]
pub struct Model {
    pub status: String,
    pub progress: String,
    pub want_online: bool,
    pub network_ready: bool,
    pub hosts: Vec<String>,
    pub connected: bool,
    pub camera_model: String,
    pub items: Vec<Entry>,
    pub items_version: u64,
    pub version: u64,
    pub saved: HashSet<String>,
    pub thumbs: HashSet<u32>,
    pub list_wanted: bool,
    pub queue: VecDeque<u32>,
    pub active: Option<Active>,
    pub thumb_queue: VecDeque<u32>,
    pub finished: Vec<Finished>,
    pub ok: u32,
    pub failed: u32,
    pub batch_open: bool,
    pub open_failures: u32,
    pub inflight: Option<u64>,
    pub next_op: u64,
    pub waiting_retry: Option<u64>,
    pub network_wait: Option<u64>,
    pub next_token: u64,
}

impl Model {
    pub fn new(saved: HashSet<String>) -> Model {
        Model { status: "尚未連線".into(), saved, ..Default::default() }
    }

    pub fn busy(&self) -> bool {
        self.active.is_some() || !self.queue.is_empty()
    }

    fn entry(&self, handle: u32) -> Option<&Entry> {
        self.items.iter().find(|e| e.handle == handle)
    }

    fn op(&mut self) -> u64 {
        self.next_op += 1;
        self.inflight = Some(self.next_op);
        self.next_op
    }

    fn token(&mut self) -> u64 {
        self.next_token += 1;
        self.next_token
    }

    fn current(&self, op: u64) -> bool {
        self.inflight == Some(op)
    }

    fn drop_link(&mut self, cmds: &mut Vec<Cmd>) {
        if self.connected {
            cmds.push(Cmd::Close);
        }
        self.connected = false;
        self.inflight = None;
    }

    fn wait_for_network(&mut self, cmds: &mut Vec<Cmd>) {
        let t = self.token();
        self.network_wait = Some(t);
        cmds.push(Cmd::After { ms: NETWORK_WAIT_MS, timer: Timer::NetworkTimeout(t) });
    }

    fn retry_later(&mut self, attempt: u32, cmds: &mut Vec<Cmd>) {
        let t = self.token();
        self.waiting_retry = Some(t);
        let ms = (RETRY_BASE_MS * attempt.max(1) as u64).min(9_000);
        cmds.push(Cmd::After { ms, timer: Timer::Retry(t) });
    }

    /// One download attempt failed (link lost, camera error, or no network in time).
    fn attempt_failed(&mut self, error: &str, cmds: &mut Vec<Cmd>) {
        let Some(mut a) = self.active.take() else { return };
        a.attempt += 1;
        let name = self.entry(a.handle).map(|e| e.filename.clone()).unwrap_or_default();
        if a.attempt >= MAX_ATTEMPTS {
            self.failed += 1;
            self.status = format!("{name} 下載失敗：{error}");
            self.items_version += 1;
        } else {
            self.status = format!("連線中斷，第 {} 次重新連線…（已下載的部分會保留）", a.attempt);
            let attempt = a.attempt;
            self.active = Some(a);
            self.retry_later(attempt, cmds);
        }
    }
}

pub fn update(m: &mut Model, msg: Msg) -> Vec<Cmd> {
    let mut cmds = Vec::new();
    m.version += 1;
    match msg {
        Msg::Ui(ui) => update_ui(m, ui, &mut cmds),

        Msg::Opened { op, host, model } => {
            if !m.current(op) {
                // A session we no longer want (disconnected meanwhile).
                cmds.push(Cmd::Close);
            } else {
                m.inflight = None;
                m.connected = true;
                m.open_failures = 0;
                m.camera_model = model.clone();
                m.hosts.retain(|h| h != &host);
                m.hosts.insert(0, host);
                m.status = format!("已連線：{model}");
            }
        }
        Msg::OpenFailed { op, error } => {
            if m.current(op) {
                m.inflight = None;
                m.connected = false;
                if m.active.is_some() {
                    m.attempt_failed(&error, &mut cmds);
                } else {
                    m.open_failures += 1;
                    if m.open_failures >= MAX_OPEN_FAILURES {
                        m.want_online = false;
                        m.status = format!("連不上相機：{error}");
                    } else {
                        m.status = "連線失敗，重試中…".into();
                        let n = m.open_failures;
                        m.retry_later(n, &mut cmds);
                    }
                }
            }
        }

        Msg::ListProgress { op, entries, done, total } => {
            if m.current(op) {
                m.items = entries;
                m.items_version += 1;
                m.progress = format!("讀取清單 {done}/{total}");
            }
        }
        Msg::Listed { op, entries } => {
            if m.current(op) {
                m.inflight = None;
                m.list_wanted = false;
                m.items = entries;
                m.items_version += 1;
                m.progress.clear();
                m.thumb_queue = m.items.iter().map(|e| e.handle).filter(|h| !m.thumbs.contains(h)).collect();
                m.status = format!("共 {} 個檔案", m.items.len());
            }
        }
        Msg::ListFailed { op, error } => {
            if m.current(op) {
                m.drop_link(&mut cmds);
                m.open_failures += 1;
                if m.open_failures >= MAX_OPEN_FAILURES {
                    m.want_online = false;
                    m.list_wanted = false;
                    m.status = format!("讀取清單失敗：{error}");
                } else {
                    m.status = "讀取清單時斷線，重試中…".into();
                    let n = m.open_failures;
                    m.retry_later(n, &mut cmds);
                }
            }
        }

        Msg::ThumbLoaded { op, handle } => {
            m.thumbs.insert(handle);
            m.items_version += 1;
            if m.current(op) {
                m.inflight = None;
            }
        }
        Msg::ThumbFailed { op, handle: _, error: _, link_lost } => {
            if m.current(op) {
                m.inflight = None;
                if link_lost {
                    m.drop_link(&mut cmds);
                }
            }
        }

        Msg::Chunk { op, handle, offset } => {
            if m.current(op) {
                m.inflight = None;
                if let Some(a) = m.active.as_mut().filter(|a| a.handle == handle) {
                    a.offset = offset;
                }
                if let Some(e) = m.entry(handle).cloned() {
                    let left = m.queue.len();
                    m.progress = if e.size_known && e.size > 0 {
                        format!("{} {}%（還有 {left} 個）", e.filename, offset * 100 / e.size)
                    } else {
                        format!("{} {} MB（還有 {left} 個）", e.filename, offset / 1_000_000)
                    };
                }
            }
        }
        Msg::Completed { op, handle, path } => {
            if m.current(op) {
                m.inflight = None;
            }
            if let Some(e) = m.entry(handle).cloned() {
                if !m.finished.iter().any(|f| f.key == e.key()) {
                    m.finished.push(Finished { filename: e.filename.clone(), path, key: e.key() });
                }
                m.ok += 1;
            }
            if m.active.as_ref().map(|a| a.handle) == Some(handle) {
                m.active = None;
            }
            m.items_version += 1;
        }
        Msg::ChunkFailed { op, handle: _, error } => {
            if m.current(op) {
                m.drop_link(&mut cmds);
                m.attempt_failed(&error, &mut cmds);
            }
        }

        Msg::RetryDue { token } => {
            if m.waiting_retry == Some(token) {
                m.waiting_retry = None;
            }
        }
        Msg::NetworkTimeout { token } => {
            if m.network_wait == Some(token) && !m.network_ready {
                m.network_wait = None;
                if m.active.is_some() {
                    m.attempt_failed("等不到相機 Wi-Fi", &mut cmds);
                    if m.active.is_some() && m.waiting_retry.is_some() {
                        // Keep waiting for Wi-Fi during the next attempt too.
                        m.wait_for_network(&mut cmds);
                    }
                } else if m.want_online {
                    m.want_online = false;
                    m.status = "等不到相機 Wi-Fi，請確認相機在「智慧型手機連線」畫面".into();
                }
            }
        }
    }
    cmds.extend(schedule(m));
    cmds
}

fn update_ui(m: &mut Model, ui: UiMsg, cmds: &mut Vec<Cmd>) {
    match ui {
        UiMsg::Connect { hosts } => {
            if !hosts.is_empty() {
                m.hosts = hosts;
            }
            m.want_online = true;
            m.open_failures = 0;
            m.list_wanted = true;
            m.waiting_retry = None;
            m.drop_link(cmds);
            if m.network_ready {
                m.status = "正在連線相機…".into();
            } else {
                m.status = "等待相機 Wi-Fi…".into();
                m.wait_for_network(cmds);
            }
        }
        UiMsg::Disconnect => {
            m.want_online = false;
            m.list_wanted = false;
            m.queue.clear();
            m.active = None;
            m.thumb_queue.clear();
            m.waiting_retry = None;
            m.network_wait = None;
            m.batch_open = false;
            m.progress.clear();
            m.drop_link(cmds);
            m.status = "已中斷連線".into();
            m.items_version += 1;
        }
        UiMsg::Refresh => {
            m.want_online = true;
            m.list_wanted = true;
            m.open_failures = 0;
        }
        UiMsg::Download { handles } => {
            for h in handles {
                let Some(e) = m.entry(h) else { continue };
                let busy = m.queue.contains(&h) || m.active.as_ref().map(|a| a.handle) == Some(h);
                if !busy && !m.saved.contains(&e.key()) {
                    m.queue.push_back(h);
                }
            }
            if !m.batch_open && m.busy() {
                m.batch_open = true;
                m.ok = 0;
                m.failed = 0;
            }
            m.want_online = true;
            m.open_failures = 0;
            m.items_version += 1;
        }
        UiMsg::Cancel => {
            m.queue.clear();
            m.active = None;
            m.waiting_retry = None;
            m.batch_open = false;
            m.progress.clear();
            m.status = "已取消下載（已下載的部分會保留）".into();
            m.items_version += 1;
        }
        UiMsg::Network { ready, hosts } => {
            if !hosts.is_empty() {
                m.hosts = hosts;
            }
            m.network_ready = ready;
            if ready {
                m.network_wait = None;
            } else {
                m.drop_link(cmds);
                if m.want_online {
                    m.status = "相機 Wi-Fi 斷線，等待重新連上…".into();
                    m.wait_for_network(cmds);
                }
            }
        }
        UiMsg::GallerySaved { key } => {
            m.finished.retain(|f| f.key != key);
            m.saved.insert(key.clone());
            m.items_version += 1;
            cmds.push(Cmd::PersistSaved { key });
        }
        UiMsg::GalleryFailed { key, error } => {
            m.finished.retain(|f| f.key != key);
            m.ok = m.ok.saturating_sub(1);
            m.failed += 1;
            m.status = format!("存到相簿失敗：{error}");
            m.items_version += 1;
        }
    }
}

/// Picks the next camera command when none is running.
pub fn schedule(m: &mut Model) -> Vec<Cmd> {
    if m.inflight.is_some() || m.waiting_retry.is_some() {
        return Vec::new();
    }
    if m.batch_open && m.active.is_none() && m.queue.is_empty() {
        m.batch_open = false;
        m.progress.clear();
        m.status = if m.failed == 0 {
            format!("下載完成：{} 個檔案", m.ok)
        } else {
            format!("下載結束：成功 {} 個，失敗 {} 個", m.ok, m.failed)
        };
        m.items_version += 1;
    }
    if !m.want_online {
        return Vec::new();
    }
    if !m.connected {
        if !m.network_ready {
            return Vec::new();
        }
        let op = m.op();
        if m.list_wanted || m.busy() {
            m.status = "正在連線相機…".into();
        }
        return vec![Cmd::Open { op, hosts: m.hosts.clone() }];
    }
    if m.list_wanted {
        let op = m.op();
        m.status = "讀取檔案清單…".into();
        return vec![Cmd::List { op }];
    }
    while m.active.is_none() {
        let Some(h) = m.queue.pop_front() else { break };
        if m.entry(h).is_some() {
            m.active = Some(Active { handle: h, offset: 0, attempt: 0 });
        }
    }
    if let Some(a) = m.active.clone() {
        if let Some(entry) = m.entry(a.handle).cloned() {
            let op = m.op();
            return vec![Cmd::Read { op, entry }];
        }
        m.active = None;
    }
    if let Some(h) = m.thumb_queue.pop_front() {
        let op = m.op();
        return vec![Cmd::Thumb { op, handle: h }];
    }
    Vec::new()
}

// ---------------------------------------------------------------- view

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemView<'a> {
    pub handle: u32,
    pub filename: &'a str,
    pub size: u64,
    pub size_known: bool,
    pub capture_date: &'a str,
    pub saved: bool,
    pub queued: bool,
    pub thumb: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct View<'a> {
    pub status: &'a str,
    pub progress: &'a str,
    pub connected: bool,
    pub want_online: bool,
    pub network_ready: bool,
    pub busy: bool,
    pub queued: usize,
    pub ok: u32,
    pub failed: u32,
    pub version: u64,
    pub items_version: u64,
    /// Present only when the list changed since the version the app already has.
    pub items: Option<Vec<ItemView<'a>>>,
    pub finished: &'a [Finished],
}

pub fn view(m: &Model, known_items_version: u64) -> View<'_> {
    let items = (known_items_version != m.items_version).then(|| {
        m.items
            .iter()
            .map(|e| ItemView {
                handle: e.handle,
                filename: &e.filename,
                size: e.size,
                size_known: e.size_known,
                capture_date: &e.capture_date,
                saved: m.saved.contains(&e.key()),
                queued: m.queue.contains(&e.handle) || m.active.as_ref().map(|a| a.handle) == Some(e.handle),
                thumb: m.thumbs.contains(&e.handle),
            })
            .collect()
    });
    View {
        status: &m.status,
        progress: &m.progress,
        connected: m.connected,
        want_online: m.want_online,
        network_ready: m.network_ready,
        busy: m.busy(),
        queued: m.queue.len(),
        ok: m.ok,
        failed: m.failed,
        version: m.version,
        items_version: m.items_version,
        items,
        finished: &m.finished,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(h: u32, name: &str) -> Entry {
        Entry { handle: h, filename: name.into(), size: 10, size_known: true, capture_date: String::new() }
    }

    fn open_op(cmds: &[Cmd]) -> u64 {
        cmds.iter()
            .find_map(|c| if let Cmd::Open { op, .. } = c { Some(*op) } else { None })
            .expect("expected Open")
    }

    fn connected_model() -> Model {
        let mut m = Model::new(HashSet::new());
        update(&mut m, Msg::Ui(UiMsg::Network { ready: true, hosts: vec!["10.0.0.1".into()] }));
        let c = update(&mut m, Msg::Ui(UiMsg::Connect { hosts: vec![] }));
        let op = open_op(&c);
        let c = update(&mut m, Msg::Opened { op, host: "10.0.0.1".into(), model: "ZV-E10".into() });
        let Cmd::List { op } = c[0] else { panic!("expected List, got {c:?}") };
        let c = update(&mut m, Msg::Listed { op, entries: vec![entry(34, "B.ARW"), entry(33, "A.JPG")] });
        assert!(matches!(c[0], Cmd::Thumb { handle: 34, .. }));
        m
    }

    #[test]
    fn waits_for_wifi_before_opening() {
        let mut m = Model::new(HashSet::new());
        let c = update(&mut m, Msg::Ui(UiMsg::Connect { hosts: vec!["10.0.0.1".into()] }));
        assert!(c.iter().all(|c| !matches!(c, Cmd::Open { .. })));
        assert!(c.iter().any(|c| matches!(c, Cmd::After { timer: Timer::NetworkTimeout(_), .. })));
        let c = update(&mut m, Msg::Ui(UiMsg::Network { ready: true, hosts: vec![] }));
        assert_eq!(c, vec![Cmd::Open { op: 1, hosts: vec!["10.0.0.1".into()] }]);
    }

    #[test]
    fn downloads_take_priority_over_thumbnails() {
        let mut m = connected_model();
        // A thumbnail is in flight; the download waits for it, then goes first.
        let c = update(&mut m, Msg::Ui(UiMsg::Download { handles: vec![33] }));
        assert!(c.is_empty());
        let thumb_op = m.inflight.unwrap();
        let c = update(&mut m, Msg::ThumbLoaded { op: thumb_op, handle: 34 });
        assert!(matches!(&c[0], Cmd::Read { entry, .. } if entry.handle == 33));
    }

    #[test]
    fn link_drop_retries_then_resumes() {
        let mut m = connected_model();
        m.thumb_queue.clear();
        let t = m.inflight.unwrap();
        update(&mut m, Msg::ThumbLoaded { op: t, handle: 34 });
        update(&mut m, Msg::Ui(UiMsg::Download { handles: vec![33] }));
        let op = m.inflight.unwrap();
        let c = update(&mut m, Msg::ChunkFailed { op, handle: 33, error: "reset".into() });
        assert!(c.contains(&Cmd::Close));
        let Some(Cmd::After { timer: Timer::Retry(token), .. }) = c.iter().find(|c| matches!(c, Cmd::After { .. })).cloned() else {
            panic!("expected retry timer: {c:?}")
        };
        assert_eq!(m.active.as_ref().unwrap().attempt, 1);
        // When the timer fires, it reconnects, then reads again.
        let c = update(&mut m, Msg::RetryDue { token });
        let op = open_op(&c);
        let c = update(&mut m, Msg::Opened { op, host: "10.0.0.1".into(), model: "ZV-E10".into() });
        assert!(matches!(&c[0], Cmd::Read { entry, .. } if entry.handle == 33));
        let op = m.inflight.unwrap();
        let c = update(&mut m, Msg::Completed { op, handle: 33, path: "/tmp/a".into() });
        assert_eq!(m.finished.len(), 1);
        assert!(m.status.starts_with("下載完成"), "{}", m.status);
        assert!(c.is_empty());
    }

    #[test]
    fn gives_up_after_max_attempts() {
        let mut m = connected_model();
        m.thumb_queue.clear();
        let t = m.inflight.unwrap();
        update(&mut m, Msg::ThumbLoaded { op: t, handle: 34 });
        update(&mut m, Msg::Ui(UiMsg::Download { handles: vec![33] }));
        for _ in 0..MAX_ATTEMPTS {
            let op = m.inflight.expect("an operation in flight");
            let c = update(&mut m, Msg::ChunkFailed { op, handle: 33, error: "reset".into() });
            if let Some(Cmd::After { timer: Timer::Retry(token), .. }) = c.iter().find(|c| matches!(c, Cmd::After { .. })).cloned() {
                let c = update(&mut m, Msg::RetryDue { token });
                let op = open_op(&c);
                update(&mut m, Msg::Opened { op, host: "10.0.0.1".into(), model: "ZV-E10".into() });
            }
        }
        assert_eq!(m.failed, 1);
        assert!(m.active.is_none());
        assert!(m.status.contains("失敗"), "{}", m.status);
    }

    #[test]
    fn stale_results_after_disconnect_are_ignored() {
        let mut m = connected_model();
        let op = m.inflight.unwrap();
        update(&mut m, Msg::Ui(UiMsg::Disconnect));
        let c = update(&mut m, Msg::ThumbFailed { op, handle: 34, error: "x".into(), link_lost: true });
        assert!(c.is_empty());
        assert!(!m.want_online);
        // A late Opened for a session nobody wants gets closed.
        let c = update(&mut m, Msg::Opened { op: 99, host: "h".into(), model: "m".into() });
        assert_eq!(c, vec![Cmd::Close]);
    }

    #[test]
    fn saved_files_are_not_queued_again() {
        let mut m = connected_model();
        update(&mut m, Msg::Ui(UiMsg::GallerySaved { key: entry(33, "A.JPG").key() }));
        update(&mut m, Msg::Ui(UiMsg::Download { handles: vec![33] }));
        assert!(m.queue.is_empty() && m.active.is_none());
    }

    #[test]
    fn ui_messages_parse_from_json() {
        let m: UiMsg = serde_json::from_str(r#"{"type":"download","handles":[1,2]}"#).unwrap();
        assert_eq!(m, UiMsg::Download { handles: vec![1, 2] });
        let m: UiMsg = serde_json::from_str(r#"{"type":"network","ready":true}"#).unwrap();
        assert_eq!(m, UiMsg::Network { ready: true, hosts: vec![] });
    }
}
