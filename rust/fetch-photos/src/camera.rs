//! Session with a Sony camera in Smartphone Connect mode. The order of steps
//! follows a ZV-E10 on firmware 2.03, and each optional Sony step is skipped
//! when the camera does not list it.

use crate::ptp::{self, op, rc, DeviceInfo, ObjectInfo};
use crate::ptpip::{Connection, Error, Response, Result, PTPIP_PORT};
use log::{debug, info, warn};
use std::time::{Duration, Instant};

/// Storage that holds the images picked with Send to Smartphone on the camera.
pub const VIRTUAL_MEDIA_1: u32 = 0x00F1_0001;
/// The memory card, exposed after the contents transfer mode is set to 2.
pub const STORAGE_MEDIA_1: u32 = 0x0001_0001;
/// Files above this size are never read with one GetObject.
const WHOLE_OBJECT_LIMIT: u64 = 256 * 1024 * 1024;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
/// The camera may take a moment to expose its storage after the mode switch.
const STORAGE_DEADLINE: Duration = Duration::from_secs(12);
const STORAGE_COOLDOWN: Duration = Duration::from_millis(600);
/// Closing must not wait long on a link that is already gone.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(2);

/// How to reach the camera. `function_mode` 1 opens the session for contents
/// transfer. `transfer_mode` 2 lets the phone browse the card, and 1 offers
/// only the images selected on the camera.
#[derive(Debug, Clone)]
pub struct Options {
    pub host: String,
    pub port: u16,
    pub guid: [u8; 16],
    pub name: String,
    pub timeout: Duration,
    pub function_mode: u32,
    pub transfer_mode: u32,
}

impl Options {
    pub fn new(host: &str) -> Options {
        Options {
            host: host.to_string(),
            port: PTPIP_PORT,
            guid: [
                0x5a, 0x56, 0x4c, 0x4b, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12,
            ],
            name: "Fetch Photos".into(),
            timeout: CONNECT_TIMEOUT,
            function_mode: 1,
            transfer_mode: 2,
        }
    }
}

/// Ways to read a file, fastest first. `LargeObject` is Sony's read with
/// 64-bit offsets, `PartialObject` the standard read with 32-bit offsets, and
/// `WholeObject` reads the whole file at once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadMethod {
    LargeObject,
    PartialObject,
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

/// An open session. `read_method` is the first method to try, and it moves
/// down only when the camera says an operation is not supported at all.
pub struct Camera {
    conn: Connection,
    pub device_info: Option<DeviceInfo>,
    pub storages: Vec<u32>,
    read_method: ReadMethod,
}

impl Camera {
    pub fn open(opts: &Options) -> Result<Camera> {
        let conn = Connection::connect(&opts.host, opts.port, opts.guid, &opts.name, opts.timeout)?;
        let mut cam = Camera {
            conn,
            device_info: None,
            storages: Vec::new(),
            read_method: ReadMethod::LargeObject,
        };
        info!(
            "Connected to {} as connection {}",
            cam.conn.camera_name, cam.conn.connection_number
        );

        if let Ok(r) = cam.try_op(op::GET_DEVICE_INFO, &[]) {
            if r.ok() {
                cam.device_info = DeviceInfo::parse(&r.data);
            }
        }
        let supports = |c: &Camera, o: u16| {
            c.device_info
                .as_ref()
                .map(|d| d.supports(o))
                .unwrap_or(true)
        };

        // Sony's open session selects contents transfer, and the standard one
        // is the fallback.
        let mut opened = false;
        if supports(&cam, op::SDIO_OPEN_SESSION) {
            let r = cam.try_op(op::SDIO_OPEN_SESSION, &[1, opts.function_mode])?;
            opened = r.ok() || r.code == rc::SESSION_ALREADY_OPEN;
        }
        if !opened {
            let r = cam.try_op(op::OPEN_SESSION, &[1])?;
            if !(r.ok() || r.code == rc::SESSION_ALREADY_OPEN) {
                return Err(Error::Response {
                    op: op::OPEN_SESSION,
                    code: r.code,
                });
            }
        }
        cam.conn.mark_session_open();

        if supports(&cam, op::SDIO_CONNECT) {
            for phase in [1u32, 2] {
                let r = cam.try_op(op::SDIO_CONNECT, &[phase, 0, 0])?;
                if !r.ok() && r.code != rc::OPERATION_NOT_SUPPORTED {
                    return Err(Error::Response {
                        op: op::SDIO_CONNECT,
                        code: r.code,
                    });
                }
            }
            let r = cam.try_op(op::SDIO_GET_EXT_DEVICE_INFO, &[300])?;
            if !r.ok() {
                cam.try_op(op::SDIO_GET_EXT_DEVICE_INFO, &[200])?;
            }
            cam.try_op(op::SDIO_CONNECT, &[3, 0, 0])?;
        }

        if supports(&cam, op::SDIO_SET_CONTENTS_TRANSFER_MODE) {
            cam.try_op(
                op::SDIO_SET_CONTENTS_TRANSFER_MODE,
                &[opts.transfer_mode, 1, 0],
            )?;
        }
        if let Some(d) = &cam.device_info {
            let has = |o: u16| d.operations.is_empty() || d.supports(o);
            // The user reads this line to learn whether the camera lets the
            // app delete photos.
            info!(
                "Camera reads by large object {}, partial object {}, whole object {}, \
                 and deletes {}",
                has(op::SDIO_GET_PARTIAL_LARGE_OBJECT),
                has(op::GET_PARTIAL_OBJECT),
                has(op::GET_OBJECT),
                d.supports(op::DELETE_OBJECT)
            );
            if !has(op::SDIO_GET_PARTIAL_LARGE_OBJECT) {
                cam.read_method = ReadMethod::PartialObject;
            }
        }

        let deadline = Instant::now() + STORAGE_DEADLINE;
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
            std::thread::sleep(STORAGE_COOLDOWN);
        }
        info!("Camera exposed storages {:08X?}", cam.storages);
        Ok(cam)
    }

    pub fn model(&self) -> String {
        match &self.device_info {
            Some(d) if !d.model.is_empty() => d.model.clone(),
            _ => self.conn.camera_name.clone(),
        }
    }

    fn try_op(&mut self, opc: u16, params: &[u32]) -> Result<Response> {
        let r = self.conn.transaction(opc, params)?;
        debug!(
            "Camera answered 0x{:04X} with {} bytes to 0x{opc:04X} {params:?}",
            r.code,
            r.data.len()
        );
        Ok(r)
    }

    /// Lists the handles of all files on all storages, skipping folders, in
    /// the order the camera reports them.
    pub fn list_handles(&mut self) -> Result<Vec<u32>> {
        let mut out = Vec::new();
        for s in self.storages.clone() {
            let r = self.try_op(op::GET_OBJECT_HANDLES, &[s, 0, 0])?;
            let flat = if r.ok() {
                ptp::parse_u32_array(&r.data)
            } else {
                Vec::new()
            };
            if !flat.is_empty() {
                out.extend(flat);
                continue;
            }
            // Some cameras list nothing for the whole storage, so the folder
            // tree is walked from the root.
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
                        Err(error) => warn!("Failed to read file {h} due to {error}, skipped"),
                    }
                }
            }
        }
        Ok(out)
    }

    /// Tells whether the camera lists DeleteObject in this session. Sony's
    /// smartphone mode on the ZV-E10 leaves it out, and then `delete` never
    /// sends anything to the camera.
    pub fn can_delete(&self) -> bool {
        self.device_info
            .as_ref()
            .is_some_and(|d| d.supports(op::DELETE_OBJECT))
    }

    /// Deletes one file on the card.
    ///
    /// # Errors
    ///
    /// Returns `Error::Response` when the camera refuses, or with the code for
    /// an unsupported operation when `can_delete` is false.
    pub fn delete(&mut self, handle: u32) -> Result<()> {
        if !self.can_delete() {
            return Err(Error::Response {
                op: op::DELETE_OBJECT,
                code: rc::OPERATION_NOT_SUPPORTED,
            });
        }
        let r = self.try_op(op::DELETE_OBJECT, &[handle, 0])?;
        if r.ok() {
            Ok(())
        } else {
            Err(Error::Response {
                op: op::DELETE_OBJECT,
                code: r.code,
            })
        }
    }

    pub fn object_info(&mut self, handle: u32) -> Result<ObjectInfo> {
        let r = self.conn.call(op::GET_OBJECT_INFO, &[handle])?;
        ObjectInfo::parse(&r.data)
            .ok_or_else(|| Error::Protocol(format!("bad ObjectInfo for {handle}")))
    }

    pub fn thumb(&mut self, handle: u32) -> Result<Vec<u8>> {
        Ok(self.conn.call(op::GET_THUMB, &[handle])?.data)
    }

    /// Reads up to `max` bytes of `handle` starting at `offset`, where `size`
    /// is the file's size when known. A result shorter than `max` means the
    /// end of the file. If the camera refuses one read method, the next is
    /// tried.
    pub fn read_chunk(
        &mut self,
        handle: u32,
        offset: u64,
        max: u32,
        size: Option<u64>,
    ) -> Result<Vec<u8>> {
        let mut method = self.read_method;
        let mut refusal = None;
        loop {
            let skip = match method {
                ReadMethod::PartialObject => offset > u32::MAX as u64,
                ReadMethod::WholeObject => size.is_some_and(|s| s > WHOLE_OBJECT_LIMIT),
                ReadMethod::LargeObject => false,
            } || self
                .device_info
                .as_ref()
                .is_some_and(|d| !d.operations.is_empty() && !d.supports(method.op()));
            if !skip {
                let o = method.op();
                let params = match method {
                    ReadMethod::LargeObject => vec![
                        handle,
                        (offset & 0xFFFF_FFFF) as u32,
                        (offset >> 32) as u32,
                        max,
                    ],
                    ReadMethod::PartialObject => vec![handle, offset as u32, max],
                    ReadMethod::WholeObject => vec![handle],
                };
                let r = self.conn.transaction(o, &params)?;
                let empty_at_start = r.ok() && r.data.is_empty() && offset == 0 && size != Some(0);
                // Logging every chunk would flood the log, so only the first
                // read and failures are recorded.
                if offset == 0 || !r.ok() || empty_at_start {
                    debug!(
                        "Camera answered 0x{:04X} with {} bytes to 0x{o:04X} {params:?}",
                        r.code,
                        r.data.len()
                    );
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
                    Error::Protocol("the camera sent an empty file".into())
                } else {
                    Error::Response {
                        op: o,
                        code: r.code,
                    }
                });
            }
            match method.next() {
                Some(n) => {
                    warn!(
                        "Failed to read file {handle} due to a refused 0x{:04X}, retrying with 0x{:04X}",
                        method.op(),
                        n.op()
                    );
                    method = n;
                }
                None => {
                    return Err(refusal.unwrap_or_else(|| {
                        Error::Protocol("the camera offers no way to read files".into())
                    }));
                }
            }
        }
    }

    /// Ends the session politely without waiting long on a dead link.
    pub fn close(mut self) {
        let _ = self.conn.set_timeout(CLOSE_TIMEOUT);
        let _ = self.conn.transaction(op::CLOSE_SESSION, &[]);
    }
}
