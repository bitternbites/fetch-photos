//! High-level session with a Sony camera in "Smartphone Connect" mode.
//!
//! Sequence follows what was observed on a ZV-E10 (firmware 2.03):
//! PTP/IP init → GetDeviceInfo → SDIO_OpenSession(1, mode) → SDIO_Connect 1, 2 →
//! SDIO_GetExtDeviceInfo → SDIO_Connect 3 → SDIO_SetContentsTransferMode → GetStorageIDs.

use crate::ptp::{self, op, rc, DeviceInfo, ObjectInfo};
use crate::ptpip::{Connection, Error, Response, Result, PTPIP_PORT};
use std::time::{Duration, Instant};

/// Storage that holds the images picked on the camera ("Send to Smartphone").
pub const VIRTUAL_MEDIA_1: u32 = 0x00F1_0001;
/// The memory card, exposed after SDIO_SetContentsTransferMode(2, 1, 0).
pub const STORAGE_MEDIA_1: u32 = 0x0001_0001;

#[derive(Debug, Clone)]
pub struct Options {
    pub host: String,
    pub port: u16,
    pub guid: [u8; 16],
    pub name: String,
    pub timeout: Duration,
    /// SDIO_OpenSession function mode; 1 = contents transfer.
    pub function_mode: u32,
    /// SDIO_SetContentsTransferMode first parameter: 2 = phone browses the card,
    /// 1 = images selected on the camera.
    pub transfer_mode: u32,
}

impl Options {
    pub fn new(host: &str) -> Options {
        Options {
            host: host.to_string(),
            port: PTPIP_PORT,
            guid: [0x5a, 0x56, 0x4c, 0x4b, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12],
            name: "Fetch Photos".into(),
            timeout: Duration::from_secs(20),
            function_mode: 1,
            transfer_mode: 2,
        }
    }
}

pub struct Camera {
    conn: Connection,
    pub device_info: Option<DeviceInfo>,
    pub storages: Vec<u32>,
    /// The first read method to try; lowered only when the camera says an operation
    /// is not supported at all.
    read_method: ReadMethod,
    log: Vec<String>,
}

/// Ways to read a file, fastest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadMethod {
    /// Sony SDIO_GetPartialLargeObject: 64-bit offsets, resumable.
    LargeObject,
    /// Standard GetPartialObject: 32-bit offsets, resumable.
    PartialObject,
    /// Standard GetObject: the whole file at once.
    WholeObject,
}

impl ReadMethod {
    fn next(self) -> Option<ReadMethod> {
        match self {
            ReadMethod::LargeObject => Some(ReadMethod::PartialObject),
            ReadMethod::PartialObject => Some(ReadMethod::WholeObject),
            ReadMethod::WholeObject => None,
        }
    }

    fn op(self) -> u16 {
        match self {
            ReadMethod::LargeObject => op::SDIO_GET_PARTIAL_LARGE_OBJECT,
            ReadMethod::PartialObject => op::GET_PARTIAL_OBJECT,
            ReadMethod::WholeObject => op::GET_OBJECT,
        }
    }
}

/// Files above this size are never read in one GetObject.
const WHOLE_OBJECT_LIMIT: u64 = 256 * 1024 * 1024;

impl Camera {
    fn note(&mut self, s: String) {
        if self.log.len() > 400 {
            self.log.drain(..200);
        }
        self.log.push(s);
    }

    pub fn take_log(&mut self) -> Vec<String> {
        for e in self.conn.take_events() {
            self.log.push(format!("event 0x{:04X} {:?}", e.code, e.params));
        }
        std::mem::take(&mut self.log)
    }

    pub fn model(&self) -> String {
        match &self.device_info {
            Some(d) if !d.model.is_empty() => d.model.clone(),
            _ => self.conn.camera_name.clone(),
        }
    }

    fn try_op(&mut self, opc: u16, params: &[u32]) -> Result<Response> {
        let r = self.conn.transaction(opc, params)?;
        self.note(format!("op 0x{opc:04X} {params:?} -> 0x{:04X} ({} bytes)", r.code, r.data.len()));
        Ok(r)
    }

    pub fn open(opts: &Options) -> Result<Camera> {
        let conn = Connection::connect(&opts.host, opts.port, opts.guid, &opts.name, opts.timeout)?;
        let mut cam = Camera {
            conn,
            device_info: None,
            storages: Vec::new(),
            read_method: ReadMethod::LargeObject,
            log: Vec::new(),
        };
        let cname = cam.conn.camera_name.clone();
        cam.note(format!("connected to '{cname}' (connection {})", cam.conn.connection_number));

        if let Ok(r) = cam.try_op(op::GET_DEVICE_INFO, &[]) {
            if r.ok() {
                cam.device_info = DeviceInfo::parse(&r.data);
            }
        }
        let supports = |c: &Camera, o: u16| c.device_info.as_ref().map(|d| d.supports(o)).unwrap_or(true);

        // Open the session in contents-transfer mode, falling back to the standard op.
        let mut opened = false;
        if supports(&cam, op::SDIO_OPEN_SESSION) {
            let r = cam.try_op(op::SDIO_OPEN_SESSION, &[1, opts.function_mode])?;
            opened = r.ok() || r.code == rc::SESSION_ALREADY_OPEN;
        }
        if !opened {
            let r = cam.try_op(op::OPEN_SESSION, &[1])?;
            if !(r.ok() || r.code == rc::SESSION_ALREADY_OPEN) {
                return Err(Error::Response { op: op::OPEN_SESSION, code: r.code });
            }
        }
        cam.conn.mark_session_open();

        if supports(&cam, op::SDIO_CONNECT) {
            for phase in [1u32, 2] {
                let r = cam.try_op(op::SDIO_CONNECT, &[phase, 0, 0])?;
                if !r.ok() && r.code != rc::OPERATION_NOT_SUPPORTED {
                    return Err(Error::Response { op: op::SDIO_CONNECT, code: r.code });
                }
            }
            let r = cam.try_op(op::SDIO_GET_EXT_DEVICE_INFO, &[300])?;
            if !r.ok() {
                cam.try_op(op::SDIO_GET_EXT_DEVICE_INFO, &[200])?;
            }
            cam.try_op(op::SDIO_CONNECT, &[3, 0, 0])?;
        }

        if supports(&cam, op::SDIO_SET_CONTENTS_TRANSFER_MODE) {
            cam.try_op(op::SDIO_SET_CONTENTS_TRANSFER_MODE, &[opts.transfer_mode, 1, 0])?;
        }
        if let Some(d) = &cam.device_info {
            let has = |o: u16| d.operations.is_empty() || d.supports(o);
            let line = format!(
                "read ops: 0x9219={} 0x101B={} 0x1009={}; delete 0x100B={}",
                has(op::SDIO_GET_PARTIAL_LARGE_OBJECT),
                has(op::GET_PARTIAL_OBJECT),
                has(op::GET_OBJECT),
                d.supports(op::DELETE_OBJECT)
            );
            if !has(op::SDIO_GET_PARTIAL_LARGE_OBJECT) {
                cam.read_method = ReadMethod::PartialObject;
            }
            cam.note(line);
        }

        // The camera may take a moment to expose its storage after the mode switch.
        let deadline = Instant::now() + Duration::from_secs(12);
        loop {
            let r = cam.try_op(op::GET_STORAGE_IDS, &[])?;
            if r.ok() {
                let ids: Vec<u32> = ptp::parse_u32_array(&r.data)
                    .into_iter()
                    .filter(|&s| s != 0 && s & 0xFFFF != 0)
                    .collect();
                if !ids.is_empty() {
                    cam.storages = ids;
                    break;
                }
            }
            if Instant::now() > deadline {
                return Err(Error::Protocol(
                    "camera did not expose any storage; is it in Smartphone Connect mode?".into(),
                ));
            }
            std::thread::sleep(Duration::from_millis(600));
        }
        let st = cam.storages.clone();
        cam.note(format!("storages {st:08X?}"));
        Ok(cam)
    }

    /// Handles of all files (not folders) on all storages, newest last as the camera reports them.
    pub fn list_handles(&mut self) -> Result<Vec<u32>> {
        let mut out = Vec::new();
        for s in self.storages.clone() {
            let r = self.try_op(op::GET_OBJECT_HANDLES, &[s, 0, 0])?;
            let flat = if r.ok() { ptp::parse_u32_array(&r.data) } else { Vec::new() };
            if !flat.is_empty() {
                out.extend(flat);
                continue;
            }
            // Fall back to walking the folder tree from the root.
            let mut stack = vec![0xFFFF_FFFFu32];
            let mut seen = 0usize;
            while let Some(parent) = stack.pop() {
                let r = self.try_op(op::GET_OBJECT_HANDLES, &[s, 0, parent])?;
                if !r.ok() {
                    continue;
                }
                for h in ptp::parse_u32_array(&r.data) {
                    seen += 1;
                    if seen > 200_000 {
                        break;
                    }
                    match self.object_info(h) {
                        Ok(oi) if oi.is_folder() => stack.push(h),
                        Ok(_) => out.push(h),
                        Err(_) => {}
                    }
                }
            }
        }
        Ok(out)
    }

    /// Whether the camera lists PTP DeleteObject in this session. Sony's smartphone
    /// mode may leave it out; then nothing is ever sent.
    pub fn can_delete(&self) -> bool {
        self.device_info.as_ref().is_some_and(|d| d.supports(op::DELETE_OBJECT))
    }

    /// Deletes one file on the card. A refusal comes back as `Error::Response`.
    pub fn delete(&mut self, handle: u32) -> Result<()> {
        if !self.can_delete() {
            return Err(Error::Response { op: op::DELETE_OBJECT, code: rc::OPERATION_NOT_SUPPORTED });
        }
        let r = self.try_op(op::DELETE_OBJECT, &[handle, 0])?;
        if r.ok() {
            Ok(())
        } else {
            Err(Error::Response { op: op::DELETE_OBJECT, code: r.code })
        }
    }

    pub fn object_info(&mut self, handle: u32) -> Result<ObjectInfo> {
        let r = self.conn.call(op::GET_OBJECT_INFO, &[handle])?;
        ObjectInfo::parse(&r.data).ok_or_else(|| Error::Protocol(format!("bad ObjectInfo for {handle}")))
    }

    pub fn thumb(&mut self, handle: u32) -> Result<Vec<u8>> {
        Ok(self.conn.call(op::GET_THUMB, &[handle])?.data)
    }

    /// Reads up to `max` bytes of an object starting at `offset`.
    /// A result shorter than `max` means the end of the file was reached.
    /// Reads up to `max` bytes of `handle` starting at `offset`. `size` is the file's
    /// size when known. If the camera refuses one read method, the next is tried.
    pub fn read_chunk(&mut self, handle: u32, offset: u64, max: u32, size: Option<u64>) -> Result<Vec<u8>> {
        let mut method = self.read_method;
        let mut refusal = None;
        loop {
            let skip = match method {
                ReadMethod::PartialObject => offset > u32::MAX as u64,
                ReadMethod::WholeObject => size.is_some_and(|s| s > WHOLE_OBJECT_LIMIT),
                ReadMethod::LargeObject => false,
            } || self.device_info.as_ref().is_some_and(|d| !d.operations.is_empty() && !d.supports(method.op()));
            if !skip {
                let o = method.op();
                let params = match method {
                    ReadMethod::LargeObject => vec![handle, (offset & 0xFFFF_FFFF) as u32, (offset >> 32) as u32, max],
                    ReadMethod::PartialObject => vec![handle, offset as u32, max],
                    ReadMethod::WholeObject => vec![handle],
                };
                let r = self.conn.transaction(o, &params)?;
                let empty_at_start = r.ok() && r.data.is_empty() && offset == 0 && size != Some(0);
                if offset == 0 || !r.ok() || empty_at_start {
                    self.note(format!("op 0x{o:04X} {params:?} -> 0x{:04X} ({} bytes)", r.code, r.data.len()));
                }
                if r.ok() && !empty_at_start {
                    if method == ReadMethod::WholeObject {
                        let start = (offset as usize).min(r.data.len());
                        return Ok(r.data[start..].to_vec());
                    }
                    return Ok(r.data);
                }
                if r.code == rc::OPERATION_NOT_SUPPORTED && method == self.read_method {
                    if let Some(n) = method.next() {
                        self.read_method = n;
                    }
                }
                refusal.get_or_insert(if r.ok() {
                    Error::Protocol("相機傳回空的檔案".into())
                } else {
                    Error::Response { op: o, code: r.code }
                });
            }
            match method.next() {
                Some(n) => {
                    self.note(format!("trying op 0x{:04X} for {handle}", n.op()));
                    method = n;
                }
                None => {
                    return Err(refusal.unwrap_or_else(|| Error::Protocol("相機沒有可用的讀檔指令".into())));
                }
            }
        }
    }

    /// Ends the session politely, without waiting long on a link that is already gone.
    pub fn close(mut self) {
        let _ = self.conn.set_timeout(Duration::from_secs(2));
        let _ = self.conn.transaction(op::CLOSE_SESSION, &[]);
    }
}
