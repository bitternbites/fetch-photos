//! The app's logic as Model-View-Update. `update` changes the model without
//! I/O and returns the camera work and timers as `Cmd`s, whose results come
//! back as `Msg`s, so only one camera command is ever in flight.
//!
//! Listing reads only the object handles. Details and thumbnails load in small
//! batches around what the user sees, which the app reports as `Visible`.

use crate::print_image::{Layout, Paper};
use crate::text;
use crate::text::Text;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::time::Duration;

pub const DOWNLOAD_ATTEMPTS: u32 = 8;
pub const OPEN_ATTEMPTS: u32 = 3;
pub const PRINT_ATTEMPTS: u32 = 3;
/// How long the camera's Wi-Fi may take to come back before an attempt fails.
pub const NETWORK_DEADLINE: Duration = Duration::from_secs(30);
/// Retries wait this long times the attempt number, up to the longest cooldown.
pub const RETRY_COOLDOWN: Duration = Duration::from_millis(1500);
pub const RETRY_LONGEST_COOLDOWN: Duration = Duration::from_secs(9);
pub const PRINT_COOLDOWN: Duration = Duration::from_secs(3);
/// File details fetched per camera command, and positions loaded before and
/// after what is on screen.
pub const INFO_BATCH: usize = 12;
pub const PREFETCH_BEHIND: usize = 6;
pub const PREFETCH_AHEAD: usize = 18;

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

/// A photo that Lightcraft exported, as the app read it from the gallery.
/// `date` is the EXIF DateTimeOriginal such as "2026:12:25 10:10:10", `model`
/// the EXIF Model such as "ZV-E10", and both are empty when missing.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EditedPhoto {
    #[serde(default)]
    pub date: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub name: String,
}

/// Lightcraft exports, indexed for matching against camera files. `dates`
/// maps a capture time to the camera models seen at that time, where an empty
/// model is unknown. `names` holds the file-name stems of exports that carried
/// no capture time.
#[derive(Debug, Clone, Default)]
pub struct EditedIndex {
    pub dates: BTreeMap<String, Vec<String>>,
    pub names: BTreeSet<String>,
    pub count: usize,
}

impl EditedIndex {
    pub fn new(photos: &[EditedPhoto]) -> EditedIndex {
        let mut ix = EditedIndex {
            count: photos.len(),
            ..Default::default()
        };
        for p in photos {
            match date_key(&p.date) {
                Some(d) => ix
                    .dates
                    .entry(d)
                    .or_default()
                    .push(p.model.trim().to_ascii_uppercase()),
                None => {
                    if let Some(n) = name_key(&p.name) {
                        ix.names.insert(n);
                    }
                }
            }
        }
        ix
    }

    /// Tells whether `e`, on a camera of model `camera`, has an edited export.
    pub fn matches(&self, e: &Entry, camera: &str) -> bool {
        let camera = camera.trim().to_ascii_uppercase();
        if let Some(models) = date_key(&e.capture_date).and_then(|d| self.dates.get(&d)) {
            let same = |m: &String| {
                m.is_empty()
                    || camera.is_empty()
                    || m.contains(&camera)
                    || camera.contains(m.as_str())
            };
            if models.iter().any(same) {
                return true;
            }
        }
        name_key(&e.filename).is_some_and(|n| self.names.contains(&n))
    }
}

/// How strictly two thumbnails must match to count as the same scene.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Strictness {
    Loose,
    #[default]
    Normal,
    Strict,
}

impl Strictness {
    /// Returns the largest fingerprint distance, out of 64 bits, that still
    /// counts as the same scene.
    pub fn max_distance(self) -> u32 {
        match self {
            Strictness::Loose => 16,
            Strictness::Normal => 11,
            Strictness::Strict => 7,
        }
    }
}

/// Rules for grouping neighbouring shots. Shots within `gap_ms` are one burst
/// unless the scene changes, and a pause up to `merge_ms` still joins the group
/// when the scene is the same.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct GroupSettings {
    pub enabled: bool,
    pub gap_ms: u64,
    pub strictness: Strictness,
    pub merge_ms: u64,
}

impl Default for GroupSettings {
    fn default() -> Self {
        GroupSettings {
            enabled: true,
            gap_ms: 2_000,
            strictness: Strictness::Normal,
            merge_ms: 30_000,
        }
    }
}

/// A photo to print, which the app copied into its own storage. `layout` is
/// the whole photo on white or filled and cropped, as set in the preview.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrintFile {
    pub path: String,
    pub name: String,
    #[serde(default)]
    pub layout: Layout,
}

/// Where a print job is, as the print executor reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrintStage {
    Preparing,
    Connecting,
    RemoveSheet,
    Sending(u8),
    Printing,
}

/// Photos waiting to print on the SELPHY, one at a time and in order.
/// `active` holds the photo being printed and how many tries it has had,
/// `printer_ready` means the phone is on the printer's Wi-Fi, and `open` stays
/// true from the first print of a batch until its queue is empty.
#[derive(Debug, Clone, Default)]
pub struct PrintQueue {
    pub queue: VecDeque<PrintFile>,
    pub active: Option<(PrintFile, u32)>,
    pub paper: Paper,
    pub printer_ready: bool,
    pub inflight: Option<u64>,
    pub waiting_retry: Option<u64>,
    pub open: bool,
    pub ok: u32,
    pub failed: u32,
    pub status: Text,
    pub last_failure: Text,
}

/// Messages the app sends as JSON tagged by a "type" field.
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
    /// Reports that the camera's Wi-Fi became usable, with candidate addresses,
    /// or was lost.
    Network {
        ready: bool,
        #[serde(default)]
        hosts: Vec<String>,
    },
    /// Deletes these files on the camera. The app has already asked the user
    /// and listed exactly these files, with RAW and JPEG pairs as chosen.
    Delete {
        handles: Vec<u32>,
    },
    /// Reports the inclusive range of positions on screen.
    Visible {
        from: usize,
        to: usize,
    },
    /// Sets how neighbouring shots are grouped.
    Grouping(GroupSettings),
    /// Prints these photos on the SELPHY. It ends the camera connection first,
    /// since the phone has to join the printer's Wi-Fi.
    Print {
        files: Vec<PrintFile>,
        #[serde(default)]
        paper: Paper,
    },
    /// Reports that the printer's Wi-Fi became usable or was lost.
    PrinterNetwork {
        ready: bool,
    },
    CancelPrint,
    /// Shows this photo large, reading its full file from the camera, or
    /// closes the large view when `handle` is missing.
    Preview {
        #[serde(default)]
        handle: Option<u32>,
    },
    /// Hides these files from the grid, to be deleted on the camera later,
    /// or shows them again.
    Hide {
        handles: Vec<u32>,
        hidden: bool,
    },
    /// Lists every Lightcraft export now in the gallery.
    Edited {
        photos: Vec<EditedPhoto>,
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
    /// The camera is open, and `can_delete` tells whether it lists deleting.
    Opened {
        op: u64,
        host: String,
        model: String,
        can_delete: bool,
    },
    OpenFailed {
        op: u64,
        error: Text,
    },
    /// Lists all object handles, newest first.
    Listed {
        op: u64,
        handles: Vec<u32>,
    },
    ListFailed {
        op: u64,
        error: Text,
    },
    /// Gives details for a batch, where `skipped` holds folders and handles the
    /// camera could not describe.
    Infos {
        op: u64,
        entries: Vec<Entry>,
        skipped: Vec<u32>,
    },
    InfoFailed {
        op: u64,
        error: Text,
    },
    /// Gives a thumbnail and its fingerprint `hash` when it could be decoded.
    ThumbLoaded {
        op: u64,
        handle: u32,
        hash: Option<u64>,
    },
    ThumbFailed {
        op: u64,
        handle: u32,
        error: Text,
        link_lost: bool,
    },
    Chunk {
        op: u64,
        handle: u32,
        offset: u64,
    },
    Completed {
        op: u64,
        handle: u32,
        path: String,
    },
    /// Reports a failed read. With `link_lost` the app reconnects and retries,
    /// and otherwise the camera refused the file and retrying will not help.
    ChunkFailed {
        op: u64,
        handle: u32,
        error: Text,
        link_lost: bool,
    },
    RetryDue {
        token: u64,
    },
    NetworkTimeout {
        token: u64,
    },
    PrintStage {
        op: u64,
        stage: PrintStage,
    },
    Printed {
        op: u64,
    },
    /// Reports a failed print, where `retry` means the printer could not be
    /// reached and trying again may help.
    PrintFailed {
        op: u64,
        error: Text,
        retry: bool,
    },
    PrintRetryDue {
        token: u64,
    },
    Deleted {
        op: u64,
        handle: u32,
    },
    PreviewChunk {
        op: u64,
        handle: u32,
        offset: u64,
    },
    PreviewReady {
        op: u64,
        handle: u32,
        path: String,
    },
    /// Reports a failed preview read, where `link_lost` means it is read again
    /// once the camera is back.
    PreviewFailed {
        op: u64,
        handle: u32,
        error: Text,
        link_lost: bool,
    },
    DeleteFailed {
        op: u64,
        handle: u32,
        error: Text,
        link_lost: bool,
        refused_all: bool,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Timer {
    Retry(u64),
    NetworkTimeout(u64),
    PrintRetry(u64),
}

impl Timer {
    pub fn into_msg(self) -> Msg {
        match self {
            Timer::Retry(token) => Msg::RetryDue { token },
            Timer::NetworkTimeout(token) => Msg::NetworkTimeout { token },
            Timer::PrintRetry(token) => Msg::PrintRetryDue { token },
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Cmd {
    Open {
        op: u64,
        hosts: Vec<String>,
    },
    Close,
    /// Lists the object handles only.
    List {
        op: u64,
    },
    /// Fetches file details for these handles.
    Info {
        op: u64,
        handles: Vec<u32>,
    },
    Thumb {
        op: u64,
        handle: u32,
    },
    /// Reads the next chunk of `entry` and appends it to its partial file.
    Read {
        op: u64,
        entry: Entry,
    },
    After {
        delay: Duration,
        timer: Timer,
    },
    /// Reads the next chunk of `entry` into its preview file.
    Preview {
        op: u64,
        entry: Entry,
    },
    /// Deletes one file on the camera's card.
    Delete {
        op: u64,
        handle: u32,
    },
    /// Prepares and prints one photo on the print thread, not the camera's.
    Print {
        op: u64,
        file: PrintFile,
        paper: Paper,
    },
    /// Stops the print in progress if it has not started printing yet.
    CancelPrint,
    /// Saves the list of files already in the gallery.
    PersistSaved,
    /// Writes the hidden list to disk.
    PersistHidden,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Active {
    pub handle: u32,
    pub offset: u64,
    pub attempt: u32,
}

/// The photo shown large, its file read from the camera into `path` up to
/// `offset`. `ready` means the whole file is there, and `error` tells why it
/// could not be read.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Preview {
    pub handle: u32,
    pub offset: u64,
    pub path: String,
    pub ready: bool,
    pub error: Text,
}

impl Preview {
    fn pending(&self) -> bool {
        !self.ready && self.error.is_empty()
    }
}

/// Everything the app knows. `handles` lists every file on the camera, newest
/// first, though `entries` may not hold its details yet. `visible` is the
/// inclusive range of positions on screen, and `hashes` holds thumbnail
/// fingerprints for grouping. `can_delete` means the camera accepts deletes in
/// this session, and `last_failure` names the latest failed file and why, for
/// the batch summary.
#[derive(Debug, Clone, Default)]
pub struct Model {
    pub status: Text,
    pub progress: Text,
    pub want_online: bool,
    pub network_ready: bool,
    pub hosts: Vec<String>,
    pub connected: bool,
    pub camera_model: String,
    pub handles: Vec<u32>,
    pub entries: BTreeMap<u32, Entry>,
    pub visible: (usize, usize),
    pub items_version: u64,
    pub version: u64,
    pub saved: BTreeSet<String>,
    pub hidden: BTreeSet<String>,
    pub hidden_checked: bool,
    pub edited: EditedIndex,
    pub thumbs: BTreeSet<u32>,
    pub hashes: BTreeMap<u32, u64>,
    pub grouping: GroupSettings,
    pub print: PrintQueue,
    pub can_delete: bool,
    pub delete_queue: VecDeque<u32>,
    pub delete_refused: BTreeSet<u32>,
    pub preview: Option<Preview>,
    pub delete_ok: u32,
    pub delete_failed: u32,
    pub delete_error: Text,
    pub delete_open: bool,
    pub thumb_failed: BTreeSet<u32>,
    pub list_wanted: bool,
    pub queue: VecDeque<u32>,
    pub active: Option<Active>,
    pub finished: Vec<Finished>,
    pub ok: u32,
    pub failed: u32,
    pub last_failure: Text,
    pub batch_open: bool,
    pub open_failures: u32,
    pub inflight: Option<u64>,
    pub next_op: u64,
    pub waiting_retry: Option<u64>,
    pub network_wait: Option<u64>,
    pub next_token: u64,
}

impl Model {
    pub fn new(saved: BTreeSet<String>) -> Model {
        Model {
            status: text!("not_connected"),
            saved,
            visible: (0, 23),
            ..Default::default()
        }
    }

    pub fn busy(&self) -> bool {
        self.active.is_some() || !self.queue.is_empty()
    }

    pub fn entry(&self, handle: u32) -> Option<&Entry> {
        self.entries.get(&handle)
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
        cmds.push(Cmd::After {
            delay: NETWORK_DEADLINE,
            timer: Timer::NetworkTimeout(t),
        });
    }

    fn retry_later(&mut self, attempt: u32, cmds: &mut Vec<Cmd>) {
        let t = self.token();
        self.waiting_retry = Some(t);
        let delay = (RETRY_COOLDOWN * attempt.max(1)).min(RETRY_LONGEST_COOLDOWN);
        cmds.push(Cmd::After {
            delay,
            timer: Timer::Retry(t),
        });
    }

    /// Returns the part of the list worth loading now, which is what is on
    /// screen plus a margin.
    pub fn window(&self) -> std::ops::Range<usize> {
        let n = self.handles.len();
        let (from, to) = self.visible;
        let start = from.saturating_sub(PREFETCH_BEHIND).min(n);
        let end = (to.max(from) + 1 + PREFETCH_AHEAD).min(n);
        start..end.max(start)
    }

    /// Counts a failed download attempt and retries it later or gives up.
    fn attempt_failed(&mut self, error: Text, cmds: &mut Vec<Cmd>) {
        let Some(mut a) = self.active.take() else {
            return;
        };
        a.attempt += 1;
        let name = self
            .entry(a.handle)
            .map(|e| e.filename.clone())
            .unwrap_or_default();
        if a.attempt >= DOWNLOAD_ATTEMPTS {
            self.failed += 1;
            self.last_failure = text!("file_error", &name, &error);
            self.status = text!("download_failed", name, error);
            self.items_version += 1;
        } else {
            self.status = text!("reconnecting", error, a.attempt);
            let attempt = a.attempt;
            self.active = Some(a);
            self.retry_later(attempt, cmds);
        }
    }

    /// Reconnects after a failed list or detail request, and gives up after a
    /// few tries.
    fn browse_failed(&mut self, what: Text, error: Text, cmds: &mut Vec<Cmd>) {
        self.drop_link(cmds);
        self.open_failures += 1;
        if self.open_failures >= OPEN_ATTEMPTS {
            self.want_online = false;
            self.list_wanted = false;
            self.status = text!("step_failed", what, error);
        } else {
            self.status = text!("step_retrying", what);
            let n = self.open_failures;
            self.retry_later(n, cmds);
        }
    }
}

/// One position in the list. `loaded` stays false until the file's details
/// are read, `edited` means a Lightcraft export of it is in the gallery, and
/// neighbouring items with the same `group` form one group.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemView<'a> {
    pub handle: u32,
    pub loaded: bool,
    pub filename: &'a str,
    pub size: u64,
    pub size_known: bool,
    pub capture_date: &'a str,
    pub saved: bool,
    pub hidden: bool,
    pub edited: bool,
    pub queued: bool,
    pub thumb: bool,
    pub group: u32,
    pub delete_refused: bool,
}

/// What the app draws. `items` is present only when the list changed since
/// the version the app already has, and `deleting` counts files still waiting
/// to be deleted.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct View<'a> {
    pub status: &'a Text,
    pub progress: &'a Text,
    pub connected: bool,
    pub want_online: bool,
    pub network_ready: bool,
    pub busy: bool,
    pub queued: usize,
    pub ok: u32,
    pub failed: u32,
    pub total: usize,
    pub loaded: usize,
    pub edited_exports: usize,
    pub version: u64,
    pub items_version: u64,
    pub items: Option<Vec<ItemView<'a>>>,
    pub finished: &'a [Finished],
    pub print: PrintView<'a>,
    pub can_delete: bool,
    pub deleting: usize,
    pub preview: Option<PreviewView<'a>>,
}

/// The photo shown large. `percent` counts how much of its file has arrived,
/// and `path` is set once all of it has.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewView<'a> {
    pub handle: u32,
    pub percent: u8,
    pub path: Option<&'a str>,
    pub error: &'a Text,
}

/// Print status. The app keeps the printer's Wi-Fi while `busy` is true.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PrintView<'a> {
    pub status: &'a Text,
    pub busy: bool,
    pub queued: usize,
    pub ok: u32,
    pub failed: u32,
}

/// Turns "2026:12:25 10:10:10" and "20261225T101010" both into
/// "20261225101010".
pub fn date_key(date: &str) -> Option<String> {
    let digits: String = date
        .chars()
        .filter(|c| c.is_ascii_digit())
        .take(14)
        .collect();
    (digits.len() == 14).then_some(digits)
}

/// Turns "DSC01234-Edit.jpg" and "DSC01234.ARW" both into "DSC01234".
pub fn name_key(name: &str) -> Option<String> {
    let key: String = name
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric())
        .collect::<String>()
        .to_ascii_uppercase();
    (key.len() >= 4 && key.chars().any(|c| c.is_ascii_digit())).then_some(key)
}

/// Converts a PTP date such as "20261225T101010.5" into milliseconds on a
/// continuous scale.
pub fn capture_ms(date: &str) -> Option<i64> {
    let b = date.as_bytes();
    if b.len() < 15 || b[8] != b'T' {
        return None;
    }
    let num = |r: std::ops::Range<usize>| -> Option<i64> { date.get(r)?.parse().ok() };
    let (y, mo, d) = (num(0..4)?, num(4..6)?, num(6..8)?);
    let (h, mi, sec) = (num(9..11)?, num(11..13)?, num(13..15)?);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || sec > 60 {
        return None;
    }
    // The camera may add tenths of a second.
    let tenths = match (b.get(15), b.get(16)) {
        (Some(b'.'), Some(c)) if c.is_ascii_digit() => (c - b'0') as i64,
        _ => 0,
    };
    // This is Howard Hinnant's days-from-civil algorithm.
    let (y, m) = if mo <= 2 {
        (y - 1, mo + 9)
    } else {
        (y, mo - 3)
    };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * m + 2) / 5 + d - 1;
    let days = era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(((days * 24 + h) * 60 + mi) * 60_000 + sec * 1000 + tenths * 100)
}

/// Gives a group number for each position of `m.handles`, and neighbours with
/// the same number are one group. Time decides first, so a burst stays
/// together. Thumbnails decide where a burst changed scene and whether a shot
/// after a pause shows the same scene again.
pub fn group_ids(m: &Model) -> Vec<u32> {
    let s = m.grouping;
    let same_group =
        |a: Option<&Entry>, a_hash: Option<u64>, b: Option<&Entry>, b_hash: Option<u64>| -> bool {
            let (Some(a), Some(b)) = (a, b) else {
                return false;
            };
            if !s.enabled {
                return false;
            }
            let (Some(ta), Some(tb)) = (capture_ms(&a.capture_date), capture_ms(&b.capture_date))
            else {
                return false;
            };
            let dt = (ta - tb).unsigned_abs();
            // The RAW and JPEG of one shot stay together.
            if dt <= 1_000
                && name_key(&a.filename).is_some()
                && name_key(&a.filename) == name_key(&b.filename)
            {
                return true;
            }
            let similar = match (a_hash, b_hash) {
                (Some(x), Some(y)) => {
                    Some(crate::similar::distance(x, y) <= s.strictness.max_distance())
                }
                _ => None,
            };
            if dt <= s.gap_ms {
                // A burst splits only where the thumbnails show a new scene.
                similar != Some(false)
            } else {
                dt <= s.merge_ms && similar == Some(true)
            }
        };
    let mut ids = Vec::with_capacity(m.handles.len());
    let mut id = 0u32;
    let mut prev: Option<&Entry> = None;
    // The nearest fingerprint in the current group is kept, so a shot without
    // a thumbnail yet does not hide the scene from the shots around it.
    let mut group_hash: Option<u64> = None;
    for (i, h) in m.handles.iter().enumerate() {
        let cur = m.entries.get(h);
        let hash = m.hashes.get(h).copied();
        if i > 0 && !same_group(prev, group_hash, cur, hash) {
            id += 1;
            group_hash = None;
        }
        if hash.is_some() {
            group_hash = hash;
        }
        ids.push(id);
        prev = cur;
    }
    ids
}

pub fn update(m: &mut Model, msg: Msg) -> Vec<Cmd> {
    let mut cmds = Vec::new();
    m.version += 1;
    match msg {
        Msg::Ui(ui) => 'ui: {
            match ui {
                UiMsg::Connect { hosts } => {
                    if !hosts.is_empty() {
                        m.hosts = hosts;
                    }
                    m.want_online = true;
                    m.open_failures = 0;
                    m.list_wanted = true;
                    m.waiting_retry = None;
                    m.drop_link(&mut cmds);
                    if m.network_ready {
                        m.status = text!("connecting");
                    } else {
                        m.status = text!("waiting_wifi");
                        m.wait_for_network(&mut cmds);
                    }
                }
                UiMsg::Disconnect => {
                    m.want_online = false;
                    m.list_wanted = false;
                    m.preview = None;
                    m.queue.clear();
                    m.active = None;
                    m.waiting_retry = None;
                    m.network_wait = None;
                    m.batch_open = false;
                    m.progress.clear();
                    m.drop_link(&mut cmds);
                    m.status = text!("disconnected");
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
                        let busy =
                            m.queue.contains(&h) || m.active.as_ref().map(|a| a.handle) == Some(h);
                        if !busy && !m.saved.contains(&e.key()) {
                            m.queue.push_back(h);
                        }
                    }
                    if !m.batch_open && m.busy() {
                        m.batch_open = true;
                        m.ok = 0;
                        m.failed = 0;
                        m.last_failure.clear();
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
                    m.status = text!("download_cancelled");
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
                        m.drop_link(&mut cmds);
                        if m.want_online {
                            m.status = text!("wifi_lost");
                            m.wait_for_network(&mut cmds);
                        }
                    }
                }
                UiMsg::Visible { from, to } => {
                    m.visible = (from, to.max(from));
                }
                UiMsg::Delete { handles } => {
                    if !m.connected {
                        m.status = text!("delete_needs_camera");
                        break 'ui;
                    }
                    if !m.can_delete {
                        m.status = text!("delete_not_allowed");
                        break 'ui;
                    }
                    if m.busy() {
                        m.status = text!("delete_after_download");
                        break 'ui;
                    }
                    let fresh: Vec<u32> = handles
                        .into_iter()
                        .filter(|h| m.handles.contains(h) && !m.delete_queue.contains(h))
                        .collect();
                    if fresh.is_empty() {
                        break 'ui;
                    }
                    if !m.delete_open {
                        m.delete_open = true;
                        m.delete_ok = 0;
                        m.delete_failed = 0;
                        m.delete_error.clear();
                    }
                    m.delete_queue.extend(fresh);
                    m.status = text!("deleting", m.delete_queue.len());
                }
                UiMsg::Print { files, paper } => {
                    if m.busy() {
                        m.print.status = text!("print_after_download");
                        break 'ui;
                    }
                    if files.is_empty() {
                        break 'ui;
                    }
                    // The phone leaves the camera's Wi-Fi for the printer's.
                    m.want_online = false;
                    m.list_wanted = false;
                    m.waiting_retry = None;
                    m.network_wait = None;
                    m.drop_link(&mut cmds);
                    if !m.print.open {
                        m.print.open = true;
                        m.print.ok = 0;
                        m.print.failed = 0;
                        m.print.last_failure.clear();
                    }
                    m.print.paper = paper;
                    m.print.queue.extend(files);
                    m.print.status = text!("print_starting");
                }
                UiMsg::PrinterNetwork { ready } => {
                    m.print.printer_ready = ready;
                }
                UiMsg::CancelPrint => {
                    let left = m.print.queue.len();
                    m.print.queue.clear();
                    m.print.waiting_retry = None;
                    if m.print.inflight.is_some() {
                        cmds.push(Cmd::CancelPrint);
                    } else {
                        m.print.active = None;
                    }
                    m.print.status = if left > 0 {
                        text!("print_cancelled_left", left)
                    } else {
                        text!("print_cancelled")
                    };
                }
                UiMsg::Grouping(g) => {
                    m.grouping = g;
                    m.items_version += 1;
                }
                UiMsg::Hide { handles, hidden } => {
                    for e in handles.iter().filter_map(|&h| m.entries.get(&h)) {
                        if hidden {
                            m.hidden.insert(e.key());
                        } else {
                            m.hidden.remove(&e.key());
                        }
                    }
                    m.items_version += 1;
                    cmds.push(Cmd::PersistHidden);
                }
                UiMsg::Preview { handle } => {
                    let Some(e) = handle.and_then(|h| m.entry(h)) else {
                        m.preview = None;
                        break 'ui;
                    };
                    if m.preview.as_ref().map(|p| p.handle) == Some(e.handle) {
                        break 'ui;
                    }
                    let name = e.filename.to_ascii_lowercase();
                    let jpeg = name.ends_with(".jpg") || name.ends_with(".jpeg");
                    m.preview = Some(Preview {
                        handle: e.handle,
                        error: if jpeg {
                            Text::default()
                        } else {
                            text!("preview_jpeg_only")
                        },
                        ..Default::default()
                    });
                    if jpeg {
                        m.want_online = true;
                        m.open_failures = 0;
                    }
                }
                UiMsg::Edited { photos } => {
                    m.edited = EditedIndex::new(&photos);
                    m.items_version += 1;
                }
                UiMsg::GallerySaved { key } => {
                    m.finished.retain(|f| f.key != key);
                    m.saved.insert(key);
                    m.items_version += 1;
                    cmds.push(Cmd::PersistSaved);
                }
                UiMsg::GalleryFailed { key, error } => {
                    m.finished.retain(|f| f.key != key);
                    m.ok = m.ok.saturating_sub(1);
                    m.failed += 1;
                    m.status = text!("gallery_failed", error);
                    m.items_version += 1;
                }
            }
        }

        Msg::Opened {
            op,
            host,
            model,
            can_delete,
        } => {
            if !m.current(op) {
                // The user disconnected meanwhile, so nobody wants this
                // session.
                cmds.push(Cmd::Close);
            } else {
                m.inflight = None;
                m.connected = true;
                m.open_failures = 0;
                m.camera_model = model.clone();
                m.can_delete = can_delete;
                m.hosts.retain(|h| h != &host);
                m.hosts.insert(0, host);
                m.status = text!("connected", model);
            }
        }
        Msg::OpenFailed { op, error } => {
            if m.current(op) {
                m.inflight = None;
                m.connected = false;
                if m.active.is_some() {
                    m.attempt_failed(error, &mut cmds);
                } else {
                    m.open_failures += 1;
                    if m.open_failures >= OPEN_ATTEMPTS {
                        m.want_online = false;
                        m.status = text!("open_failed", error);
                    } else {
                        m.status = text!("open_retrying");
                        let n = m.open_failures;
                        m.retry_later(n, &mut cmds);
                    }
                }
            }
        }

        Msg::Listed { op, handles } => {
            if m.current(op) {
                m.inflight = None;
                m.list_wanted = false;
                m.open_failures = 0;
                let keep: BTreeSet<u32> = handles.iter().copied().collect();
                m.entries.retain(|h, _| keep.contains(h));
                m.thumbs.retain(|h| keep.contains(h));
                m.thumb_failed.clear();
                m.hidden_checked = false;
                m.handles = handles;
                m.items_version += 1;
                m.progress.clear();
                m.status = text!("file_count", m.handles.len());
            }
        }
        Msg::ListFailed { op, error } => {
            if m.current(op) {
                m.browse_failed(text!("step_list"), error, &mut cmds);
            }
        }

        Msg::Infos {
            op,
            entries,
            skipped,
        } => {
            for e in entries {
                m.entries.insert(e.handle, e);
            }
            if !skipped.is_empty() {
                let skip: BTreeSet<u32> = skipped.into_iter().collect();
                m.handles.retain(|h| !skip.contains(h));
            }
            m.items_version += 1;
            if m.current(op) {
                m.inflight = None;
                m.open_failures = 0;
            }
        }
        Msg::InfoFailed { op, error } => {
            if m.current(op) {
                m.browse_failed(text!("step_info"), error, &mut cmds);
            }
        }

        Msg::ThumbLoaded { op, handle, hash } => {
            m.thumbs.insert(handle);
            if let Some(h) = hash {
                m.hashes.insert(handle, h);
            }
            m.items_version += 1;
            if m.current(op) {
                m.inflight = None;
            }
        }
        Msg::ThumbFailed {
            op,
            handle,
            error: _,
            link_lost,
        } => {
            m.thumb_failed.insert(handle);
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
                        text!("progress_percent", e.filename, offset * 100 / e.size, left)
                    } else {
                        text!("progress_mb", e.filename, offset / 1_000_000, left)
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
                    m.finished.push(Finished {
                        filename: e.filename.clone(),
                        path,
                        key: e.key(),
                    });
                }
                m.ok += 1;
            }
            if m.active.as_ref().map(|a| a.handle) == Some(handle) {
                m.active = None;
            }
            m.items_version += 1;
        }
        Msg::ChunkFailed {
            op,
            handle,
            error,
            link_lost,
        } => {
            if m.current(op) {
                if link_lost {
                    m.drop_link(&mut cmds);
                    m.attempt_failed(error, &mut cmds);
                } else {
                    m.inflight = None;
                    m.active = None;
                    m.failed += 1;
                    let name = m
                        .entry(handle)
                        .map(|e| e.filename.clone())
                        .unwrap_or_default();
                    m.last_failure = text!("file_error", &name, &error);
                    m.status = text!("download_failed", name, error);
                    m.items_version += 1;
                }
            }
        }

        Msg::PreviewChunk { op, handle, offset } => {
            if m.current(op) {
                m.inflight = None;
            }
            if let Some(p) = m.preview.as_mut().filter(|p| p.handle == handle) {
                p.offset = offset;
            }
        }
        Msg::PreviewReady { op, handle, path } => {
            if m.current(op) {
                m.inflight = None;
            }
            if let Some(p) = m.preview.as_mut().filter(|p| p.handle == handle) {
                p.path = path;
                p.ready = true;
            }
        }
        Msg::PreviewFailed {
            op,
            handle,
            error,
            link_lost,
        } => {
            if m.current(op) {
                if link_lost {
                    m.drop_link(&mut cmds);
                } else {
                    m.inflight = None;
                    if let Some(p) = m.preview.as_mut().filter(|p| p.handle == handle) {
                        p.error = error;
                    }
                }
            }
        }
        Msg::Deleted { op, handle } => {
            if m.current(op) {
                m.inflight = None;
            }
            m.handles.retain(|&h| h != handle);
            m.entries.remove(&handle);
            m.thumbs.remove(&handle);
            m.hashes.remove(&handle);
            m.delete_refused.remove(&handle);
            if m.preview.as_ref().map(|p| p.handle) == Some(handle) {
                m.preview = None;
            }
            m.delete_ok += 1;
            m.items_version += 1;
        }
        Msg::DeleteFailed {
            op,
            handle,
            error,
            link_lost,
            refused_all,
        } => {
            if m.current(op) {
                m.inflight = None;
                m.delete_failed += 1;
                m.delete_error = error;
                if link_lost {
                    // Deleting stops, and the user can try again after
                    // reconnecting.
                    m.delete_failed += m.delete_queue.len() as u32;
                    m.delete_queue.clear();
                    m.drop_link(&mut cmds);
                } else {
                    m.delete_refused.insert(handle);
                    if refused_all {
                        // The camera does not delete at all, so the rest would
                        // fail the same way.
                        m.can_delete = false;
                        let rest: Vec<u32> = m.delete_queue.drain(..).collect();
                        m.delete_failed += rest.len() as u32;
                        m.delete_refused.extend(rest);
                    }
                }
                m.items_version += 1;
            }
        }
        Msg::PrintStage { op, stage } => {
            if m.print.inflight == Some(op) {
                let name = m
                    .print
                    .active
                    .as_ref()
                    .map(|(f, _)| f.name.clone())
                    .unwrap_or_default();
                let left = m.print.queue.len();
                let more = if left > 0 {
                    text!("print_left", left)
                } else {
                    Text::default()
                };
                m.print.status = match stage {
                    PrintStage::Preparing => text!("print_preparing", name, more),
                    PrintStage::Connecting => text!("print_connecting"),
                    PrintStage::RemoveSheet => text!("print_remove_sheet"),
                    PrintStage::Sending(p) => text!("print_sending", name, p, more),
                    PrintStage::Printing => text!("print_printing", name, more),
                };
            }
        }
        Msg::Printed { op } => {
            if m.print.inflight == Some(op) {
                m.print.inflight = None;
                m.print.active = None;
                m.print.ok += 1;
            }
        }
        Msg::PrintFailed { op, error, retry } => {
            if m.print.inflight == Some(op) {
                m.print.inflight = None;
                let Some((file, attempt)) = m.print.active.take() else {
                    return cmds;
                };
                if retry && attempt + 1 < PRINT_ATTEMPTS {
                    m.print.status = text!("print_retrying", error, PRINT_COOLDOWN.as_secs());
                    m.print.active = Some((file, attempt + 1));
                    let t = m.token();
                    m.print.waiting_retry = Some(t);
                    cmds.push(Cmd::After {
                        delay: PRINT_COOLDOWN,
                        timer: Timer::PrintRetry(t),
                    });
                } else {
                    m.print.failed += 1;
                    m.print.last_failure = text!("file_error", &file.name, error);
                    if !retry {
                        // A printer error stops the batch, since the printer
                        // needs attention.
                        m.print.failed += m.print.queue.len() as u32;
                        m.print.queue.clear();
                    }
                }
            }
        }
        Msg::PrintRetryDue { token } => {
            if m.print.waiting_retry == Some(token) {
                m.print.waiting_retry = None;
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
                    m.attempt_failed(text!("wifi_never_came"), &mut cmds);
                    if m.active.is_some() && m.waiting_retry.is_some() {
                        // Keep waiting for Wi-Fi during the next attempt too.
                        m.wait_for_network(&mut cmds);
                    }
                } else if m.want_online {
                    m.want_online = false;
                    m.status = text!("wifi_never_came_hint");
                }
            }
        }
    }
    cmds.extend(schedule(m));
    cmds.extend(schedule_print(m));
    cmds
}

/// Starts the next print when the printer is reachable and nothing is printing.
pub fn schedule_print(m: &mut Model) -> Vec<Cmd> {
    if m.print.inflight.is_some() || m.print.waiting_retry.is_some() || !m.print.open {
        return Vec::new();
    }
    if m.print.active.is_none() {
        if let Some(f) = m.print.queue.pop_front() {
            m.print.active = Some((f, 0));
        }
    }
    let Some((file, _)) = m.print.active.clone() else {
        m.print.open = false;
        m.print.status = if m.print.failed == 0 {
            text!("print_done", m.print.ok)
        } else {
            text!(
                "print_summary",
                m.print.ok,
                m.print.failed,
                &m.print.last_failure
            )
        };
        return Vec::new();
    };
    if !m.print.printer_ready {
        m.print.status = text!("print_join_wifi");
        return Vec::new();
    }
    m.next_op += 1;
    let op = m.next_op;
    m.print.inflight = Some(op);
    vec![Cmd::Print {
        op,
        file,
        paper: m.print.paper,
    }]
}

/// Picks the next camera command when none is running, in the order connect,
/// list, the photo shown large, downloads, deletes, details for the visible
/// page and its thumbnails.
pub fn schedule(m: &mut Model) -> Vec<Cmd> {
    if m.inflight.is_some() || m.waiting_retry.is_some() {
        return Vec::new();
    }
    if m.batch_open && m.active.is_none() && m.queue.is_empty() {
        m.batch_open = false;
        m.progress.clear();
        m.status = if m.failed == 0 {
            text!("download_done", m.ok)
        } else {
            text!("download_summary", m.ok, m.failed, &m.last_failure)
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
            m.status = text!("connecting");
        }
        return vec![Cmd::Open {
            op,
            hosts: m.hosts.clone(),
        }];
    }
    if m.list_wanted {
        let op = m.op();
        m.status = text!("listing");
        return vec![Cmd::List { op }];
    }
    let shown = m.preview.as_ref().filter(|p| p.pending()).map(|p| p.handle);
    if let Some(entry) = shown.and_then(|h| m.entry(h)).cloned() {
        let op = m.op();
        return vec![Cmd::Preview { op, entry }];
    }
    while m.active.is_none() {
        let Some(h) = m.queue.pop_front() else { break };
        if m.entry(h).is_some() {
            m.active = Some(Active {
                handle: h,
                offset: 0,
                attempt: 0,
            });
        }
    }
    if let Some(a) = m.active.clone() {
        if let Some(entry) = m.entry(a.handle).cloned() {
            let op = m.op();
            return vec![Cmd::Read { op, entry }];
        }
        m.active = None;
    }
    if let Some(h) = m.delete_queue.pop_front() {
        let op = m.op();
        return vec![Cmd::Delete { op, handle: h }];
    }
    if m.delete_open {
        m.delete_open = false;
        m.status = if m.delete_failed == 0 {
            text!("delete_done", m.delete_ok)
        } else {
            text!(
                "delete_summary",
                m.delete_ok,
                m.delete_failed,
                &m.delete_error
            )
        };
    }
    let window = m.window();
    let missing: Vec<u32> = m.handles[window.clone()]
        .iter()
        .copied()
        .filter(|h| !m.entries.contains_key(h))
        .take(INFO_BATCH)
        .collect();
    if !missing.is_empty() {
        let op = m.op();
        return vec![Cmd::Info {
            op,
            handles: missing,
        }];
    }
    let next_thumb = m.handles[window]
        .iter()
        .copied()
        .find(|h| !m.thumbs.contains(h) && !m.thumb_failed.contains(h));
    if let Some(h) = next_thumb {
        let op = m.op();
        return vec![Cmd::Thumb { op, handle: h }];
    }
    // With files hidden, the details of every file are read in the
    // background, so hidden files gone from the camera leave the list.
    if m.hidden.is_empty() || m.hidden_checked || m.list_wanted {
        return Vec::new();
    }
    let unread: Vec<u32> = m
        .handles
        .iter()
        .copied()
        .filter(|h| !m.entries.contains_key(h))
        .take(INFO_BATCH)
        .collect();
    if !unread.is_empty() {
        let op = m.op();
        return vec![Cmd::Info {
            op,
            handles: unread,
        }];
    }
    m.hidden_checked = true;
    let on_camera: BTreeSet<String> = m.entries.values().map(Entry::key).collect();
    // A card holding none of the saved or hidden files is likely another
    // card, and its listing says nothing about the hidden ones.
    let same_card = m
        .saved
        .iter()
        .chain(&m.hidden)
        .any(|k| on_camera.contains(k));
    let before = m.hidden.len();
    if same_card {
        m.hidden.retain(|k| on_camera.contains(k));
    }
    if m.hidden.len() == before {
        return Vec::new();
    }
    m.items_version += 1;
    vec![Cmd::PersistHidden]
}

pub fn view(m: &Model, known_items_version: u64) -> View<'_> {
    let queued = |h: u32| m.queue.contains(&h) || m.active.as_ref().map(|a| a.handle) == Some(h);
    let items = (known_items_version != m.items_version).then(|| {
        let groups = group_ids(m);
        m.handles
            .iter()
            .zip(groups)
            .map(|(&h, group)| match m.entries.get(&h) {
                Some(e) => ItemView {
                    handle: h,
                    loaded: true,
                    filename: &e.filename,
                    size: e.size,
                    size_known: e.size_known,
                    capture_date: &e.capture_date,
                    saved: m.saved.contains(&e.key()),
                    hidden: m.hidden.contains(&e.key()),
                    edited: m.edited.matches(e, &m.camera_model),
                    queued: queued(h),
                    thumb: m.thumbs.contains(&h),
                    group,
                    delete_refused: m.delete_refused.contains(&h),
                },
                None => ItemView {
                    handle: h,
                    loaded: false,
                    filename: "",
                    size: 0,
                    size_known: false,
                    capture_date: "",
                    saved: false,
                    hidden: false,
                    edited: false,
                    queued: false,
                    thumb: false,
                    group,
                    delete_refused: false,
                },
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
        total: m.handles.len(),
        loaded: m.entries.len(),
        edited_exports: m.edited.count,
        version: m.version,
        items_version: m.items_version,
        items,
        finished: &m.finished,
        print: PrintView {
            status: &m.print.status,
            busy: m.print.open,
            queued: m.print.queue.len() + m.print.active.is_some() as usize,
            ok: m.print.ok,
            failed: m.print.failed,
        },
        can_delete: m.can_delete && m.connected,
        deleting: m.delete_queue.len(),
        preview: m.preview.as_ref().map(|p| {
            let size = m.entry(p.handle).filter(|e| e.size_known).map(|e| e.size);
            PreviewView {
                handle: p.handle,
                percent: match size {
                    _ if p.ready => 100,
                    Some(size) if size > 0 => (p.offset * 99 / size).min(99) as u8,
                    _ => 0,
                },
                path: p.ready.then_some(p.path.as_str()),
                error: &p.error,
            }
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(h: u32, name: &str) -> Entry {
        Entry {
            handle: h,
            filename: name.into(),
            size: 10,
            size_known: true,
            capture_date: String::new(),
        }
    }

    fn open_op(cmds: &[Cmd]) -> u64 {
        cmds.iter()
            .find_map(|c| {
                if let Cmd::Open { op, .. } = c {
                    Some(*op)
                } else {
                    None
                }
            })
            .expect("the update must open the camera")
    }

    /// Builds a model that is connected, has listed handles 34 and 33 with
    /// their details, and has the first thumbnail in flight.
    fn connected_model() -> Model {
        let mut m = Model::new(BTreeSet::new());
        update(
            &mut m,
            Msg::Ui(UiMsg::Network {
                ready: true,
                hosts: vec!["10.0.0.1".into()],
            }),
        );
        let c = update(&mut m, Msg::Ui(UiMsg::Connect { hosts: vec![] }));
        let op = open_op(&c);
        let c = update(
            &mut m,
            Msg::Opened {
                op,
                host: "10.0.0.1".into(),
                model: "ZV-E10".into(),
                can_delete: true,
            },
        );
        let Cmd::List { op } = c[0] else {
            panic!("expected List, got {c:?}")
        };
        let c = update(
            &mut m,
            Msg::Listed {
                op,
                handles: vec![34, 33],
            },
        );
        let Cmd::Info { op, ref handles } = c[0] else {
            panic!("expected Info, got {c:?}")
        };
        assert_eq!(handles, &vec![34, 33]);
        let c = update(
            &mut m,
            Msg::Infos {
                op,
                entries: vec![entry(34, "B.ARW"), entry(33, "A.JPG")],
                skipped: vec![],
            },
        );
        assert!(matches!(c[0], Cmd::Thumb { handle: 34, .. }), "{c:?}");
        m
    }

    /// Finishes whatever thumbnail is in flight and stops loading more.
    fn settle(m: &mut Model) {
        m.thumb_failed.extend(m.handles.iter().copied());
        if let Some(op) = m.inflight {
            update(
                m,
                Msg::ThumbLoaded {
                    op,
                    handle: 34,
                    hash: None,
                },
            );
        }
    }

    #[test]
    fn camera_opened_only_after_wifi_ready() {
        let mut m = Model::new(BTreeSet::new());
        let c = update(
            &mut m,
            Msg::Ui(UiMsg::Connect {
                hosts: vec!["10.0.0.1".into()],
            }),
        );
        assert!(c.iter().all(|c| !matches!(c, Cmd::Open { .. })));
        assert!(c.iter().any(|c| matches!(
            c,
            Cmd::After {
                timer: Timer::NetworkTimeout(_),
                ..
            }
        )));
        let c = update(
            &mut m,
            Msg::Ui(UiMsg::Network {
                ready: true,
                hosts: vec![],
            }),
        );
        assert_eq!(
            c,
            vec![Cmd::Open {
                op: 1,
                hosts: vec!["10.0.0.1".into()]
            }]
        );
    }

    #[test]
    fn details_loaded_only_for_visible_page() {
        let mut m = Model::new(BTreeSet::new());
        m.network_ready = true;
        m.want_online = true;
        m.connected = true;
        let c = update(&mut m, Msg::Ui(UiMsg::Refresh));
        let Cmd::List { op } = c[0] else {
            panic!("{c:?}")
        };
        let handles: Vec<u32> = (1..=500).rev().collect();
        let c = update(&mut m, Msg::Listed { op, handles });
        let Cmd::Info { op, ref handles } = c[0] else {
            panic!("{c:?}")
        };
        assert_eq!(handles.len(), INFO_BATCH);
        assert_eq!(handles[0], 500, "newest first");
        // After a scroll far down, the next batch comes from there and not from
        // the top.
        update(&mut m, Msg::Ui(UiMsg::Visible { from: 300, to: 320 }));
        let entries: Vec<Entry> = c_handles(&c).iter().map(|&h| entry(h, "X.JPG")).collect();
        let c = update(
            &mut m,
            Msg::Infos {
                op,
                entries,
                skipped: vec![],
            },
        );
        let Cmd::Info { handles, .. } = &c[0] else {
            panic!("{c:?}")
        };
        assert!(
            handles
                .iter()
                .all(|&h| (500 - 345..=500 - 294).contains(&h)),
            "{handles:?}"
        );
        assert!(m.entries.len() < 30, "only a page is loaded");
    }

    fn c_handles(c: &[Cmd]) -> Vec<u32> {
        match &c[0] {
            Cmd::Info { handles, .. } => handles.clone(),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn folders_dropped_from_list() {
        let mut m = connected_model();
        settle(&mut m);
        m.list_wanted = true;
        let c = schedule(&mut m);
        let Cmd::List { op } = c[0] else {
            panic!("{c:?}")
        };
        let c = update(
            &mut m,
            Msg::Listed {
                op,
                handles: vec![40, 34, 33],
            },
        );
        let Cmd::Info { op, ref handles } = c[0] else {
            panic!("{c:?}")
        };
        assert_eq!(handles, &vec![40]);
        update(
            &mut m,
            Msg::Infos {
                op,
                entries: vec![],
                skipped: vec![40],
            },
        );
        assert_eq!(m.handles, vec![34, 33]);
    }

    #[test]
    fn downloads_scheduled_before_thumbnails() {
        let mut m = connected_model();
        // A thumbnail is in flight, so the download waits for it and then goes
        // first.
        let c = update(&mut m, Msg::Ui(UiMsg::Download { handles: vec![33] }));
        assert!(c.is_empty());
        let thumb_op = m.inflight.unwrap();
        let c = update(
            &mut m,
            Msg::ThumbLoaded {
                op: thumb_op,
                handle: 34,
                hash: None,
            },
        );
        assert!(matches!(&c[0], Cmd::Read { entry, .. } if entry.handle == 33));
    }

    #[test]
    fn download_resumed_after_link_dropped() {
        let mut m = connected_model();
        settle(&mut m);
        update(&mut m, Msg::Ui(UiMsg::Download { handles: vec![33] }));
        let op = m.inflight.unwrap();
        let c = update(
            &mut m,
            Msg::ChunkFailed {
                op,
                handle: 33,
                error: text!("link_lost", "reset"),
                link_lost: true,
            },
        );
        assert!(c.contains(&Cmd::Close));
        let Some(Cmd::After {
            timer: Timer::Retry(token),
            ..
        }) = c.iter().find(|c| matches!(c, Cmd::After { .. })).cloned()
        else {
            panic!("expected retry timer: {c:?}")
        };
        assert_eq!(m.active.as_ref().unwrap().attempt, 1);
        // When the timer fires, it reconnects, then reads again.
        let c = update(&mut m, Msg::RetryDue { token });
        let op = open_op(&c);
        let c = update(
            &mut m,
            Msg::Opened {
                op,
                host: "10.0.0.1".into(),
                model: "ZV-E10".into(),
                can_delete: true,
            },
        );
        assert!(matches!(&c[0], Cmd::Read { entry, .. } if entry.handle == 33));
        let op = m.inflight.unwrap();
        let c = update(
            &mut m,
            Msg::Completed {
                op,
                handle: 33,
                path: "/tmp/a".into(),
            },
        );
        assert_eq!(m.finished.len(), 1);
        assert_eq!(m.status.key, "download_done", "{}", m.status);
        assert!(c.is_empty());
    }

    #[test]
    fn download_failed_without_retry_when_refused() {
        let mut m = connected_model();
        settle(&mut m);
        update(
            &mut m,
            Msg::Ui(UiMsg::Download {
                handles: vec![33, 34],
            }),
        );
        let op = m.inflight.unwrap();
        let c = update(
            &mut m,
            Msg::ChunkFailed {
                op,
                handle: 33,
                error: text!("camera_refused", "0x1009", "0x2002"),
                link_lost: false,
            },
        );
        assert!(!c.contains(&Cmd::Close), "the link is fine: {c:?}");
        assert!(
            matches!(&c[0], Cmd::Read { entry, .. } if entry.handle == 34),
            "next file starts: {c:?}"
        );
        let op = m.inflight.unwrap();
        update(
            &mut m,
            Msg::Completed {
                op,
                handle: 34,
                path: "/tmp/b".into(),
            },
        );
        assert!(
            m.status.to_string()
                == "download_summary(1, 1, file_error(A.JPG, camera_refused(0x1009, 0x2002)))",
            "{}",
            m.status
        );
    }

    #[test]
    fn download_failed_after_all_attempts() {
        let mut m = connected_model();
        settle(&mut m);
        update(&mut m, Msg::Ui(UiMsg::Download { handles: vec![33] }));
        for _ in 0..DOWNLOAD_ATTEMPTS {
            let op = m.inflight.expect("an operation must be in flight");
            let c = update(
                &mut m,
                Msg::ChunkFailed {
                    op,
                    handle: 33,
                    error: text!("link_lost", "reset"),
                    link_lost: true,
                },
            );
            if let Some(Cmd::After {
                timer: Timer::Retry(token),
                ..
            }) = c.iter().find(|c| matches!(c, Cmd::After { .. })).cloned()
            {
                let c = update(&mut m, Msg::RetryDue { token });
                let op = open_op(&c);
                update(
                    &mut m,
                    Msg::Opened {
                        op,
                        host: "10.0.0.1".into(),
                        model: "ZV-E10".into(),
                        can_delete: true,
                    },
                );
            }
        }
        assert_eq!(m.failed, 1);
        assert!(m.active.is_none());
        assert!(m.status.has("file_error"), "{}", m.status);
    }

    #[test]
    fn results_ignored_after_disconnect() {
        let mut m = connected_model();
        let op = m.inflight.unwrap();
        update(&mut m, Msg::Ui(UiMsg::Disconnect));
        let c = update(
            &mut m,
            Msg::ThumbFailed {
                op,
                handle: 34,
                error: text!("link_lost", "x"),
                link_lost: true,
            },
        );
        assert!(c.is_empty());
        assert!(!m.want_online);
        // A late Opened for a session nobody wants gets closed.
        let c = update(
            &mut m,
            Msg::Opened {
                op: 99,
                host: "h".into(),
                model: "m".into(),
                can_delete: false,
            },
        );
        assert_eq!(c, vec![Cmd::Close]);
    }

    #[test]
    fn saved_files_not_queued_again() {
        let mut m = connected_model();
        update(
            &mut m,
            Msg::Ui(UiMsg::GallerySaved {
                key: entry(33, "A.JPG").key(),
            }),
        );
        update(&mut m, Msg::Ui(UiMsg::Download { handles: vec![33] }));
        assert!(m.queue.is_empty() && m.active.is_none());
    }

    #[test]
    fn view_listed_with_unloaded_positions() {
        let mut m = connected_model();
        m.handles.push(5);
        let v = view(&m, 0);
        let items = v.items.unwrap();
        assert_eq!(items.len(), 3);
        assert!(items[0].loaded && !items[2].loaded);
        assert_eq!(v.total, 3);
    }

    #[test]
    fn photos_marked_edited_when_lightcraft_export_matches() {
        let mut m = connected_model();
        let mut a = entry(33, "DSC00033.ARW");
        a.capture_date = "20261225T101010".into();
        let mut b = entry(34, "DSC00034.JPG");
        b.capture_date = "20261225T101011".into();
        m.entries.insert(33, a);
        m.entries.insert(34, b);
        let msg: UiMsg = serde_json::from_str(
            r#"{"type":"edited","photos":[{"date":"2026:12:25 10:10:10","model":"ZV-E10","name":"IMG_1.jpg"},
                {"date":"2026:12:25 10:10:11","model":"ILCE-7M4","name":"x.jpg"}]}"#,
        )
        .unwrap();
        update(&mut m, Msg::Ui(msg));
        let v = view(&m, 0);
        let items = v.items.unwrap();
        let by = |h: u32| items.iter().find(|i| i.handle == h).unwrap().edited;
        assert!(by(33), "same time, same camera");
        assert!(!by(34), "same time, other camera");
        // An export with no capture time matches by file name.
        update(
            &mut m,
            Msg::Ui(UiMsg::Edited {
                photos: vec![EditedPhoto {
                    name: "DSC00034-Edit.jpg".into(),
                    ..Default::default()
                }],
            }),
        );
        let items = view(&m, 0).items.unwrap();
        assert!(items.iter().find(|i| i.handle == 34).unwrap().edited);
        assert!(!items.iter().find(|i| i.handle == 33).unwrap().edited);
    }

    fn shot(h: u32, name: &str, date: &str) -> Entry {
        Entry {
            handle: h,
            filename: name.into(),
            size: 10,
            size_known: true,
            capture_date: date.into(),
        }
    }

    /// Builds a model holding these shots, newest first, and fingerprints.
    fn shots(list: &[(u32, &str, &str, Option<u64>)]) -> Model {
        let mut m = Model::new(BTreeSet::new());
        for &(h, name, date, hash) in list {
            m.handles.push(h);
            m.entries.insert(h, shot(h, name, date));
            if let Some(x) = hash {
                m.hashes.insert(h, x);
            }
        }
        m
    }

    #[test]
    fn capture_times_parsed_on_continuous_scale() {
        assert_eq!(
            capture_ms("20261225T101011").unwrap() - capture_ms("20261225T101010").unwrap(),
            1000
        );
        assert_eq!(
            capture_ms("20270101T000000").unwrap() - capture_ms("20261231T235959").unwrap(),
            1000
        );
        assert_eq!(
            capture_ms("20261225T101010.5").unwrap() - capture_ms("20261225T101010").unwrap(),
            500
        );
        assert_eq!(capture_ms(""), None);
        assert_eq!(capture_ms("20261325T101010"), None);
    }

    #[test]
    fn shots_grouped_by_burst_and_split_on_scene_change() {
        let bird = 0x0F0F_0F0F_0F0F_0F0Fu64;
        // The same bird differs in 3 bits.
        let same_bird = bird ^ 0b111;
        let flower = !bird;
        let m = shots(&[
            // A burst of the bird ends with a flower still within the burst
            // gap. Shot 7 has no thumbnail yet, so time decides.
            (10, "DSC00010.ARW", "20261225T101003", Some(flower)),
            (9, "DSC00009.ARW", "20261225T101002", Some(same_bird)),
            (8, "DSC00008.ARW", "20261225T101001.5", Some(bird)),
            (7, "DSC00007.ARW", "20261225T101001", None),
            // The same bird after a 20 s pause joins the group.
            (6, "DSC00006.ARW", "20261225T100941", Some(bird)),
            // A different scene after a 20 s pause starts a new group.
            (5, "DSC00005.ARW", "20261225T100921", Some(flower)),
            // The RAW and JPEG of one shot, 10 minutes earlier, stay together.
            (4, "DSC00004.JPG", "20261225T095000", None),
            (3, "DSC00004.ARW", "20261225T095000", None),
        ]);
        assert_eq!(group_ids(&m), vec![0, 1, 1, 1, 1, 2, 3, 3]);
    }

    #[test]
    fn groups_changed_by_strictness_and_switch() {
        let a = 0u64;
        // A 12-bit difference is a new scene when normal and the same when loose.
        let b = 0xFFF;
        let mut m = shots(&[
            (2, "DSC00002.ARW", "20261225T101001", Some(b)),
            (1, "DSC00001.ARW", "20261225T101000", Some(a)),
        ]);
        assert_eq!(group_ids(&m), vec![0, 1]);
        let msg: UiMsg = serde_json::from_str(
            r#"{"type":"grouping","enabled":true,"gapMs":2000,"strictness":"loose"}"#,
        )
        .unwrap();
        update(&mut m, Msg::Ui(msg));
        assert_eq!(group_ids(&m), vec![0, 0]);
        update(
            &mut m,
            Msg::Ui(UiMsg::Grouping(GroupSettings {
                enabled: false,
                ..GroupSettings::default()
            })),
        );
        assert_eq!(group_ids(&m), vec![0, 1]);
    }

    fn pf(name: &str) -> PrintFile {
        PrintFile {
            path: format!("/tmp/{name}"),
            name: name.into(),
            layout: Layout::Fit,
        }
    }

    fn print_op(c: &[Cmd]) -> (u64, String) {
        c.iter()
            .find_map(|c| {
                if let Cmd::Print { op, file, .. } = c {
                    Some((*op, file.name.clone()))
                } else {
                    None
                }
            })
            .expect("the update must start a print")
    }

    #[test]
    fn photos_printed_in_order_after_camera_closed() {
        let mut m = connected_model();
        settle(&mut m);
        let msg: UiMsg = serde_json::from_str(
            r#"{"type":"print","paper":"square","files":[{"path":"/tmp/a.jpg","name":"a.jpg"},{"path":"/tmp/b.jpg","name":"b.jpg"}]}"#,
        )
        .unwrap();
        let c = update(&mut m, Msg::Ui(msg));
        assert!(c.contains(&Cmd::Close), "the camera link is closed: {c:?}");
        assert!(!m.want_online);
        assert!(
            c.iter().all(|c| !matches!(c, Cmd::Print { .. })),
            "waits for the printer's Wi-Fi"
        );
        let c = update(&mut m, Msg::Ui(UiMsg::PrinterNetwork { ready: true }));
        let (op, name) = print_op(&c);
        assert_eq!(name, "a.jpg");
        assert!(matches!(
            c[0],
            Cmd::Print {
                paper: Paper::Square,
                ..
            }
        ));
        update(
            &mut m,
            Msg::PrintStage {
                op,
                stage: PrintStage::Sending(40),
            },
        );
        assert!(
            m.print.status.to_string() == "print_sending(a.jpg, 40, print_left(1))",
            "{}",
            m.print.status
        );
        let c = update(&mut m, Msg::Printed { op });
        let (op, name) = print_op(&c);
        assert_eq!(name, "b.jpg");
        update(&mut m, Msg::Printed { op });
        assert_eq!(m.print.status, text!("print_done", 2u32));
        assert!(!view(&m, 0).print.busy);
    }

    #[test]
    fn print_retried_when_unreachable_and_stopped_on_printer_error() {
        let mut m = Model::new(BTreeSet::new());
        update(&mut m, Msg::Ui(UiMsg::PrinterNetwork { ready: true }));
        let c = update(
            &mut m,
            Msg::Ui(UiMsg::Print {
                files: vec![pf("a.jpg"), pf("b.jpg"), pf("c.jpg")],
                paper: Paper::Card,
            }),
        );
        let (op, _) = print_op(&c);
        let c = update(
            &mut m,
            Msg::PrintFailed {
                op,
                error: text!("printer_not_found"),
                retry: true,
            },
        );
        let Some(Cmd::After {
            timer: Timer::PrintRetry(t),
            ..
        }) = c.first().cloned()
        else {
            panic!("{c:?}")
        };
        let c = update(&mut m, Msg::PrintRetryDue { token: t });
        let (op, name) = print_op(&c);
        assert_eq!(name, "a.jpg", "the same photo again");
        let c = update(
            &mut m,
            Msg::PrintFailed {
                op,
                error: text!("printer_error", "0xFF0001"),
                retry: false,
            },
        );
        assert!(c.is_empty());
        assert_eq!((m.print.ok, m.print.failed), (0, 3));
        assert!(
            m.print.status.has("printer_error") && m.print.status.to_string().contains("a.jpg"),
            "{}",
            m.print.status
        );
    }

    #[test]
    fn print_refused_during_downloads() {
        let mut m = connected_model();
        settle(&mut m);
        update(&mut m, Msg::Ui(UiMsg::Download { handles: vec![33] }));
        let c = update(
            &mut m,
            Msg::Ui(UiMsg::Print {
                files: vec![pf("a.jpg")],
                paper: Paper::Card,
            }),
        );
        assert!(c
            .iter()
            .all(|c| !matches!(c, Cmd::Close | Cmd::Print { .. })));
        assert_eq!(m.print.status.key, "print_after_download");
        assert!(m.want_online);
    }

    #[test]
    fn files_deleted_and_refusals_marked() {
        let mut m = connected_model();
        settle(&mut m);
        let c = update(
            &mut m,
            Msg::Ui(UiMsg::Delete {
                handles: vec![34, 33, 99],
            }),
        );
        let Cmd::Delete { op, handle } = c[0] else {
            panic!("{c:?}")
        };
        assert_eq!(
            handle, 34,
            "in the order given; unknown handles are skipped"
        );
        let c = update(&mut m, Msg::Deleted { op, handle: 34 });
        assert!(!m.handles.contains(&34) && !m.entries.contains_key(&34));
        let Cmd::Delete { op, handle: 33 } = c[0] else {
            panic!("{c:?}")
        };
        update(
            &mut m,
            Msg::DeleteFailed {
                op,
                handle: 33,
                error: text!("delete_refused", "0x2002"),
                link_lost: false,
                refused_all: false,
            },
        );
        assert!(
            m.status.to_string().starts_with("delete_summary(1, 1,"),
            "{}",
            m.status
        );
        assert!(view(&m, 0)
            .items
            .unwrap()
            .iter()
            .any(|i| i.handle == 33 && i.delete_refused));
    }

    #[test]
    fn deletes_not_sent_again_after_camera_refused_all() {
        let mut m = connected_model();
        settle(&mut m);
        let c = update(
            &mut m,
            Msg::Ui(UiMsg::Delete {
                handles: vec![34, 33],
            }),
        );
        let Cmd::Delete { op, .. } = c[0] else {
            panic!("{c:?}")
        };
        let c = update(
            &mut m,
            Msg::DeleteFailed {
                op,
                handle: 34,
                error: text!("delete_denied"),
                link_lost: false,
                refused_all: true,
            },
        );
        assert!(c.iter().all(|c| !matches!(c, Cmd::Delete { .. })), "{c:?}");
        assert!(!m.can_delete && !view(&m, 0).can_delete);
        assert_eq!(m.delete_failed, 2);
        let c = update(&mut m, Msg::Ui(UiMsg::Delete { handles: vec![33] }));
        assert!(c.iter().all(|c| !matches!(c, Cmd::Delete { .. })));
        assert_eq!(m.status.key, "delete_not_allowed");
    }

    #[test]
    fn delete_refused_without_camera_support() {
        let mut m = connected_model();
        m.can_delete = false;
        let c = update(&mut m, Msg::Ui(UiMsg::Delete { handles: vec![33] }));
        assert!(c.iter().all(|c| !matches!(c, Cmd::Delete { .. })));
    }

    #[test]
    fn preview_read_until_ready() {
        let mut m = connected_model();
        settle(&mut m);
        let c = update(&mut m, Msg::Ui(UiMsg::Preview { handle: Some(33) }));
        let Cmd::Preview {
            op,
            entry: ref shown,
        } = c[0]
        else {
            panic!("expected Preview, got {c:?}")
        };
        assert_eq!(shown.handle, 33);
        let c = update(
            &mut m,
            Msg::PreviewChunk {
                op,
                handle: 33,
                offset: 5,
            },
        );
        assert_eq!(view(&m, 0).preview.unwrap().percent, 49);
        let Cmd::Preview { op, .. } = c[0] else {
            panic!("expected Preview, got {c:?}")
        };
        let c = update(
            &mut m,
            Msg::PreviewReady {
                op,
                handle: 33,
                path: "/p/33.jpg".into(),
            },
        );
        assert!(c.iter().all(|c| !matches!(c, Cmd::Preview { .. })), "{c:?}");
        let v = view(&m, 0).preview.unwrap();
        assert_eq!((v.percent, v.path), (100, Some("/p/33.jpg")));
        assert!(m.finished.is_empty() && !m.saved.contains(&entry(33, "A.JPG").key()));
    }

    #[test]
    fn preview_read_between_download_chunks() {
        let mut m = connected_model();
        settle(&mut m);
        let c = update(&mut m, Msg::Ui(UiMsg::Download { handles: vec![33] }));
        let Cmd::Read { op, .. } = c[0] else {
            panic!("expected Read, got {c:?}")
        };
        let c = update(&mut m, Msg::Ui(UiMsg::Preview { handle: Some(33) }));
        assert!(c.is_empty(), "{c:?}");
        let c = update(
            &mut m,
            Msg::Chunk {
                op,
                handle: 33,
                offset: 3,
            },
        );
        assert!(matches!(c[0], Cmd::Preview { .. }), "{c:?}");
    }

    #[test]
    fn preview_refused_for_raw_and_closed_without_handle() {
        let mut m = connected_model();
        settle(&mut m);
        let c = update(&mut m, Msg::Ui(UiMsg::Preview { handle: Some(34) }));
        assert!(c.iter().all(|c| !matches!(c, Cmd::Preview { .. })), "{c:?}");
        assert!(!view(&m, 0).preview.unwrap().error.is_empty());
        update(&mut m, Msg::Ui(UiMsg::Preview { handle: None }));
        assert!(view(&m, 0).preview.is_none());
    }

    #[test]
    fn preview_read_again_after_link_lost() {
        let mut m = connected_model();
        settle(&mut m);
        let c = update(&mut m, Msg::Ui(UiMsg::Preview { handle: Some(33) }));
        let Cmd::Preview { op, .. } = c[0] else {
            panic!("expected Preview, got {c:?}")
        };
        let c = update(
            &mut m,
            Msg::PreviewFailed {
                op,
                handle: 33,
                error: text!("link_lost", "reset"),
                link_lost: true,
            },
        );
        assert!(c.iter().any(|c| matches!(c, Cmd::Open { .. })), "{c:?}");
        assert!(m.preview.as_ref().unwrap().pending());
    }

    #[test]
    fn hidden_marked_and_shown_again() {
        let mut m = connected_model();
        settle(&mut m);
        let c = update(
            &mut m,
            Msg::Ui(UiMsg::Hide {
                handles: vec![33],
                hidden: true,
            }),
        );
        assert!(c.contains(&Cmd::PersistHidden), "{c:?}");
        let items = view(&m, 0).items.unwrap();
        assert!(items.iter().any(|i| i.handle == 33 && i.hidden));
        assert!(items.iter().any(|i| i.handle == 34 && !i.hidden));
        update(
            &mut m,
            Msg::Ui(UiMsg::Hide {
                handles: vec![33],
                hidden: false,
            }),
        );
        assert!(m.hidden.is_empty());
    }

    #[test]
    fn hidden_dropped_once_gone_from_camera() {
        let mut m = connected_model();
        settle(&mut m);
        m.hidden = [entry(33, "A.JPG").key(), "GONE.JPG|10".into()].into();
        let c = update(&mut m, Msg::Ui(UiMsg::Visible { from: 0, to: 1 }));
        assert!(c.contains(&Cmd::PersistHidden), "{c:?}");
        assert_eq!(m.hidden, [entry(33, "A.JPG").key()].into());
    }

    #[test]
    fn hidden_kept_while_details_unread() {
        let mut m = connected_model();
        settle(&mut m);
        m.hidden = [entry(33, "A.JPG").key(), "GONE.JPG|10".into()].into();
        m.handles.push(99);
        m.thumb_failed.insert(99);
        let c = update(&mut m, Msg::Ui(UiMsg::Visible { from: 0, to: 0 }));
        assert!(
            matches!(&c[0], Cmd::Info { handles, .. } if handles == &vec![99]),
            "{c:?}"
        );
        assert_eq!(m.hidden.len(), 2);
    }

    #[test]
    fn hidden_kept_for_another_card() {
        let mut m = connected_model();
        settle(&mut m);
        m.hidden = ["OTHER.JPG|10".into()].into();
        let c = update(&mut m, Msg::Ui(UiMsg::Visible { from: 0, to: 1 }));
        assert!(!c.contains(&Cmd::PersistHidden), "{c:?}");
        assert_eq!(m.hidden.len(), 1);
    }

    #[test]
    fn ui_messages_parsed_from_json() {
        let m: UiMsg = serde_json::from_str(r#"{"type":"download","handles":[1,2]}"#).unwrap();
        assert_eq!(
            m,
            UiMsg::Download {
                handles: vec![1, 2]
            }
        );
        let m: UiMsg = serde_json::from_str(r#"{"type":"visible","from":3,"to":20}"#).unwrap();
        assert_eq!(m, UiMsg::Visible { from: 3, to: 20 });
        let m: UiMsg = serde_json::from_str(r#"{"type":"preview","handle":5}"#).unwrap();
        assert_eq!(m, UiMsg::Preview { handle: Some(5) });
        let m: UiMsg = serde_json::from_str(r#"{"type":"preview"}"#).unwrap();
        assert_eq!(m, UiMsg::Preview { handle: None });
        let m: UiMsg =
            serde_json::from_str(r#"{"type":"hide","handles":[7],"hidden":true}"#).unwrap();
        assert_eq!(
            m,
            UiMsg::Hide {
                handles: vec![7],
                hidden: true
            }
        );
    }
}
