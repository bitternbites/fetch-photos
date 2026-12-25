//! PTP/IP transport (ISO 15740 / CIPA DC-005): packet framing, the two-channel
//! handshake, and request/response transactions with optional data phases.

use std::collections::VecDeque;
use std::fmt;
use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

pub const PTPIP_PORT: u16 = 15740;
const PROTOCOL_VERSION: u32 = 0x0001_0000;
/// Largest single packet we accept. A 3 MB chunk fits easily.
const MAX_PACKET: u32 = 64 * 1024 * 1024;

pub mod kind {
    pub const INIT_COMMAND_REQUEST: u32 = 1;
    pub const INIT_COMMAND_ACK: u32 = 2;
    pub const INIT_EVENT_REQUEST: u32 = 3;
    pub const INIT_EVENT_ACK: u32 = 4;
    pub const INIT_FAIL: u32 = 5;
    pub const OPERATION_REQUEST: u32 = 6;
    pub const OPERATION_RESPONSE: u32 = 7;
    pub const EVENT: u32 = 8;
    pub const START_DATA: u32 = 9;
    pub const DATA: u32 = 10;
    pub const CANCEL: u32 = 11;
    pub const END_DATA: u32 = 12;
    pub const PROBE_REQUEST: u32 = 13;
    pub const PROBE_RESPONSE: u32 = 14;
}

pub const RC_OK: u16 = 0x2001;

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    Protocol(String),
    InitFail(u32),
    Response { op: u16, code: u16 },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "network error: {e}"),
            Error::Protocol(s) => write!(f, "protocol error: {s}"),
            Error::InitFail(r) => write!(f, "camera refused the connection (reason 0x{r:08X})"),
            Error::Response { op, code } => {
                write!(f, "operation 0x{op:04X} failed with response 0x{code:04X}")
            }
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Error::Io(e)
    }
}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone)]
pub struct Packet {
    pub kind: u32,
    pub body: Vec<u8>,
}

pub fn read_packet(s: &mut impl Read) -> Result<Packet> {
    let mut h = [0u8; 8];
    s.read_exact(&mut h)?;
    let len = u32::from_le_bytes([h[0], h[1], h[2], h[3]]);
    let kind = u32::from_le_bytes([h[4], h[5], h[6], h[7]]);
    if len < 8 || len > MAX_PACKET {
        return Err(Error::Protocol(format!("bad packet length {len}")));
    }
    let mut body = vec![0u8; (len - 8) as usize];
    s.read_exact(&mut body)?;
    Ok(Packet { kind, body })
}

pub fn write_packet(s: &mut impl Write, kind: u32, body: &[u8]) -> Result<()> {
    let len = (body.len() + 8) as u32;
    let mut buf = Vec::with_capacity(len as usize);
    buf.extend_from_slice(&len.to_le_bytes());
    buf.extend_from_slice(&kind.to_le_bytes());
    buf.extend_from_slice(body);
    s.write_all(&buf)?;
    s.flush()?;
    Ok(())
}

pub fn utf16z(s: &str) -> Vec<u8> {
    let mut out = Vec::new();
    for u in s.encode_utf16() {
        out.extend_from_slice(&u.to_le_bytes());
    }
    out.extend_from_slice(&[0, 0]);
    out
}

/// Reads a NUL-terminated UTF-16LE string; returns the string and bytes consumed.
pub fn read_utf16z(b: &[u8]) -> (String, usize) {
    let mut units = Vec::new();
    let mut i = 0;
    while i + 1 < b.len() {
        let u = u16::from_le_bytes([b[i], b[i + 1]]);
        i += 2;
        if u == 0 {
            break;
        }
        units.push(u);
    }
    (String::from_utf16_lossy(&units), i)
}

fn le32(b: &[u8], at: usize) -> Result<u32> {
    b.get(at..at + 4)
        .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
        .ok_or_else(|| Error::Protocol("short packet".into()))
}

fn le16(b: &[u8], at: usize) -> Result<u16> {
    b.get(at..at + 2)
        .map(|s| u16::from_le_bytes([s[0], s[1]]))
        .ok_or_else(|| Error::Protocol("short packet".into()))
}

#[derive(Debug, Clone)]
pub struct Event {
    pub code: u16,
    pub transaction_id: u32,
    pub params: Vec<u32>,
}

#[derive(Debug, Clone)]
pub struct Response {
    pub code: u16,
    pub params: Vec<u32>,
    pub data: Vec<u8>,
}

impl Response {
    pub fn ok(&self) -> bool {
        self.code == RC_OK
    }
}

pub struct Connection {
    cmd: TcpStream,
    event: TcpStream,
    event_thread: Option<JoinHandle<()>>,
    events: Arc<Mutex<VecDeque<Event>>>,
    next_tid: u32,
    session_open: bool,
    pub connection_number: u32,
    pub camera_guid: [u8; 16],
    pub camera_name: String,
}

fn resolve(host: &str, port: u16) -> Result<SocketAddr> {
    (host, port)
        .to_socket_addrs()?
        .next()
        .ok_or_else(|| Error::Protocol(format!("cannot resolve {host}")))
}

impl Connection {
    pub fn connect(
        host: &str,
        port: u16,
        guid: [u8; 16],
        name: &str,
        timeout: Duration,
    ) -> Result<Connection> {
        let addr = resolve(host, port)?;
        let mut cmd = TcpStream::connect_timeout(&addr, timeout)?;
        cmd.set_nodelay(true)?;
        cmd.set_read_timeout(Some(timeout))?;
        cmd.set_write_timeout(Some(timeout))?;

        let mut body = Vec::new();
        body.extend_from_slice(&guid);
        body.extend_from_slice(&utf16z(name));
        body.extend_from_slice(&PROTOCOL_VERSION.to_le_bytes());
        write_packet(&mut cmd, kind::INIT_COMMAND_REQUEST, &body)?;

        let ack = read_packet(&mut cmd)?;
        let (connection_number, camera_guid, camera_name) = match ack.kind {
            kind::INIT_COMMAND_ACK => {
                let n = le32(&ack.body, 0)?;
                let mut g = [0u8; 16];
                if ack.body.len() >= 20 {
                    g.copy_from_slice(&ack.body[4..20]);
                }
                let (nm, _) = read_utf16z(ack.body.get(20..).unwrap_or(&[]));
                (n, g, nm)
            }
            kind::INIT_FAIL => return Err(Error::InitFail(le32(&ack.body, 0).unwrap_or(0))),
            k => return Err(Error::Protocol(format!("unexpected packet {k} during init"))),
        };

        let mut event = TcpStream::connect_timeout(&addr, timeout)?;
        event.set_nodelay(true)?;
        event.set_read_timeout(Some(timeout))?;
        event.set_write_timeout(Some(timeout))?;
        write_packet(&mut event, kind::INIT_EVENT_REQUEST, &connection_number.to_le_bytes())?;
        let eack = read_packet(&mut event)?;
        match eack.kind {
            kind::INIT_EVENT_ACK => {}
            kind::INIT_FAIL => return Err(Error::InitFail(le32(&eack.body, 0).unwrap_or(0))),
            k => return Err(Error::Protocol(format!("unexpected packet {k} on event channel"))),
        }
        // The event channel can stay quiet for a long time: block without timeout.
        event.set_read_timeout(None)?;

        let events = Arc::new(Mutex::new(VecDeque::new()));
        let ev2 = events.clone();
        let mut ev_reader = event.try_clone()?;
        let event_thread = std::thread::Builder::new()
            .name("ptpip-events".into())
            .spawn(move || loop {
                match read_packet(&mut ev_reader) {
                    Ok(p) if p.kind == kind::EVENT => {
                        if let (Ok(code), Ok(tid)) = (le16(&p.body, 0), le32(&p.body, 2)) {
                            let params = p.body[6..]
                                .chunks_exact(4)
                                .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                                .collect();
                            let mut q = ev2.lock().unwrap();
                            q.push_back(Event { code, transaction_id: tid, params });
                            while q.len() > 256 {
                                q.pop_front();
                            }
                        }
                    }
                    Ok(p) if p.kind == kind::PROBE_REQUEST => {
                        if write_packet(&mut ev_reader, kind::PROBE_RESPONSE, &[]).is_err() {
                            break;
                        }
                    }
                    Ok(_) => {}
                    Err(_) => break,
                }
            })
            .ok();

        Ok(Connection {
            cmd,
            event,
            event_thread,
            events,
            next_tid: 0,
            session_open: false,
            connection_number,
            camera_guid,
            camera_name,
        })
    }

    /// Called once a session is open: transaction IDs then start at 1.
    pub fn mark_session_open(&mut self) {
        if !self.session_open {
            self.session_open = true;
            self.next_tid = 1;
        }
    }

    pub fn take_events(&self) -> Vec<Event> {
        self.events.lock().unwrap().drain(..).collect()
    }

    fn tid(&mut self) -> u32 {
        if !self.session_open {
            return 0;
        }
        let t = self.next_tid;
        self.next_tid = self.next_tid.wrapping_add(1).max(1);
        t
    }

    /// Runs one transaction. Data sent by the camera is collected in `Response::data`.
    pub fn transaction(&mut self, op: u16, params: &[u32]) -> Result<Response> {
        self.transaction_inner(op, params, None)
    }

    /// Runs one transaction with a data-out phase (host to camera).
    pub fn transaction_out(&mut self, op: u16, params: &[u32], data: &[u8]) -> Result<Response> {
        self.transaction_inner(op, params, Some(data))
    }

    fn transaction_inner(&mut self, op: u16, params: &[u32], out: Option<&[u8]>) -> Result<Response> {
        if params.len() > 5 {
            return Err(Error::Protocol("too many parameters".into()));
        }
        let tid = self.tid();
        let mut body = Vec::with_capacity(10 + 4 * params.len());
        body.extend_from_slice(&(if out.is_some() { 2u32 } else { 1u32 }).to_le_bytes());
        body.extend_from_slice(&op.to_le_bytes());
        body.extend_from_slice(&tid.to_le_bytes());
        for p in params {
            body.extend_from_slice(&p.to_le_bytes());
        }
        write_packet(&mut self.cmd, kind::OPERATION_REQUEST, &body)?;

        if let Some(d) = out {
            let mut sd = Vec::with_capacity(12);
            sd.extend_from_slice(&tid.to_le_bytes());
            sd.extend_from_slice(&(d.len() as u64).to_le_bytes());
            write_packet(&mut self.cmd, kind::START_DATA, &sd)?;
            let mut ed = Vec::with_capacity(4 + d.len());
            ed.extend_from_slice(&tid.to_le_bytes());
            ed.extend_from_slice(d);
            write_packet(&mut self.cmd, kind::END_DATA, &ed)?;
        }

        let mut data = Vec::new();
        loop {
            let p = read_packet(&mut self.cmd)?;
            match p.kind {
                kind::START_DATA => {
                    let total = p
                        .body
                        .get(4..12)
                        .map(|s| u64::from_le_bytes(s.try_into().unwrap()))
                        .unwrap_or(0);
                    data.reserve(total.min(MAX_PACKET as u64) as usize);
                }
                kind::DATA | kind::END_DATA => {
                    if p.body.len() >= 4 {
                        data.extend_from_slice(&p.body[4..]);
                    }
                }
                kind::OPERATION_RESPONSE => {
                    let code = le16(&p.body, 0)?;
                    let params = p
                        .body
                        .get(6..)
                        .unwrap_or(&[])
                        .chunks_exact(4)
                        .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                        .collect();
                    return Ok(Response { code, params, data });
                }
                kind::PROBE_REQUEST => {
                    write_packet(&mut self.cmd, kind::PROBE_RESPONSE, &[])?;
                }
                kind::CANCEL => {
                    return Err(Error::Protocol(format!("camera cancelled operation 0x{op:04X}")));
                }
                _ => {}
            }
        }
    }

    /// Like `transaction`, but turns a non-OK response code into an error.
    pub fn call(&mut self, op: u16, params: &[u32]) -> Result<Response> {
        let r = self.transaction(op, params)?;
        if r.ok() {
            Ok(r)
        } else {
            Err(Error::Response { op, code: r.code })
        }
    }

    pub fn set_timeout(&mut self, t: Duration) -> Result<()> {
        self.cmd.set_read_timeout(Some(t))?;
        self.cmd.set_write_timeout(Some(t))?;
        Ok(())
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        let _ = self.cmd.shutdown(Shutdown::Both);
        let _ = self.event.shutdown(Shutdown::Both);
        if let Some(t) = self.event_thread.take() {
            let _ = t.join();
        }
    }
}
