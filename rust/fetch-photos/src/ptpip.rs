//! PTP/IP transport (ISO 15740 / CIPA DC-005): packet framing, the two-channel
//! handshake, and request/response transactions with optional data phases.

use deku::prelude::*;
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

impl Packet {
    /// Decodes the body as `T`, ignoring any bytes after it.
    pub fn parse<'a, T: DekuContainerRead<'a>>(&'a self) -> Result<T> {
        parse_prefix(&self.body).map(|(_, v)| v)
    }
}

/// Decodes `T` from the front of `b`, returning the rest too.
pub fn parse_prefix<'a, T: DekuContainerRead<'a>>(b: &'a [u8]) -> Result<(&'a [u8], T)> {
    let ((rest, _bits), v) = T::from_bytes((b, 0))
        .map_err(|e| Error::Protocol(format!("bad packet: {e}")))?;
    Ok((rest, v))
}

fn encode<T: DekuContainerWrite>(v: &T) -> Result<Vec<u8>> {
    v.to_bytes().map_err(|e| Error::Protocol(format!("cannot encode packet: {e}")))
}

/// Every PTP/IP packet starts with its total length and its type.
#[derive(Debug, Clone, Copy, PartialEq, DekuRead, DekuWrite)]
#[deku(endian = "little")]
pub struct Header {
    pub length: u32,
    pub kind: u32,
}

/// NUL-terminated UTF-16LE string, as used for names in the init packets.
#[derive(Debug, Clone, Default, PartialEq, DekuRead, DekuWrite)]
#[deku(endian = "endian", ctx = "endian: deku::ctx::Endian", ctx_default = "deku::ctx::Endian::Little")]
pub struct Utf16z {
    #[deku(until = "|u: &u16| *u == 0")]
    units: Vec<u16>,
}

impl Utf16z {
    pub fn new(s: &str) -> Utf16z {
        Utf16z { units: s.encode_utf16().filter(|&u| u != 0).chain(std::iter::once(0)).collect() }
    }
}

impl fmt::Display for Utf16z {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let units: Vec<u16> = self.units.iter().copied().take_while(|&u| u != 0).collect();
        f.write_str(&String::from_utf16_lossy(&units))
    }
}

#[derive(Debug, Clone, PartialEq, DekuRead, DekuWrite)]
#[deku(endian = "little")]
pub struct InitCommandRequest {
    pub guid: [u8; 16],
    pub name: Utf16z,
    pub protocol_version: u32,
}

/// The camera's reply to `InitCommandRequest`; its name and version follow and are
/// read separately, so a camera that leaves them out can still connect.
#[derive(Debug, Clone, PartialEq, DekuRead, DekuWrite)]
#[deku(endian = "little")]
pub struct InitCommandAck {
    pub connection_number: u32,
    pub guid: [u8; 16],
}

#[derive(Debug, Clone, PartialEq, DekuRead, DekuWrite)]
#[deku(endian = "little")]
pub struct InitEventRequest {
    pub connection_number: u32,
}

#[derive(Debug, Clone, PartialEq, DekuRead, DekuWrite)]
#[deku(endian = "little")]
pub struct InitFail {
    pub reason: u32,
}

/// Data phase of an operation request.
pub mod data_phase {
    pub const NONE_OR_IN: u32 = 1;
    pub const OUT: u32 = 2;
}

#[derive(Debug, Clone, PartialEq, DekuRead, DekuWrite)]
#[deku(endian = "little")]
pub struct OperationRequest {
    pub data_phase: u32,
    pub code: u16,
    pub transaction_id: u32,
    #[deku(read_all)]
    pub params: Vec<u32>,
}

/// Used for both operation responses and events: a code, a transaction, parameters.
#[derive(Debug, Clone, PartialEq, DekuRead, DekuWrite)]
#[deku(endian = "little")]
pub struct OperationResponse {
    pub code: u16,
    pub transaction_id: u32,
    #[deku(read_all)]
    pub params: Vec<u32>,
}

pub type Event = OperationResponse;

#[derive(Debug, Clone, PartialEq, DekuRead, DekuWrite)]
#[deku(endian = "little")]
pub struct StartData {
    pub transaction_id: u32,
    pub total_length: u64,
}

/// Start of a DATA or END_DATA packet; the payload is the rest of the body.
#[derive(Debug, Clone, PartialEq, DekuRead, DekuWrite)]
#[deku(endian = "little")]
pub struct DataHeader {
    pub transaction_id: u32,
}

pub fn read_packet(s: &mut impl Read) -> Result<Packet> {
    let mut h = [0u8; 8];
    s.read_exact(&mut h)?;
    let (_, Header { length, kind }) = parse_prefix::<Header>(&h)?;
    if !(8..=MAX_PACKET).contains(&length) {
        return Err(Error::Protocol(format!("bad packet length {length}")));
    }
    let mut body = vec![0u8; (length - 8) as usize];
    s.read_exact(&mut body)?;
    Ok(Packet { kind, body })
}

pub fn write_packet(s: &mut impl Write, kind: u32, body: &[u8]) -> Result<()> {
    let header = Header { length: (body.len() + 8) as u32, kind };
    let mut buf = encode(&header)?;
    buf.extend_from_slice(body);
    s.write_all(&buf)?;
    s.flush()?;
    Ok(())
}

/// Writes a packet whose body is a deku type.
pub fn send<T: DekuContainerWrite>(s: &mut impl Write, kind: u32, body: &T) -> Result<()> {
    write_packet(s, kind, &encode(body)?)
}

/// A DATA or END_DATA packet: the transaction header, then `payload`.
pub fn send_data(s: &mut impl Write, kind: u32, transaction_id: u32, payload: &[u8]) -> Result<()> {
    let mut body = encode(&DataHeader { transaction_id })?;
    body.extend_from_slice(payload);
    write_packet(s, kind, &body)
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

        let request = InitCommandRequest { guid, name: Utf16z::new(name), protocol_version: PROTOCOL_VERSION };
        send(&mut cmd, kind::INIT_COMMAND_REQUEST, &request)?;

        let ack = read_packet(&mut cmd)?;
        let (connection_number, camera_guid, camera_name) = match ack.kind {
            kind::INIT_COMMAND_ACK => {
                let (rest, head) = parse_prefix::<InitCommandAck>(&ack.body)?;
                let name = parse_prefix::<Utf16z>(rest).map(|(_, n)| n.to_string()).unwrap_or_default();
                (head.connection_number, head.guid, name)
            }
            kind::INIT_FAIL => return Err(Error::InitFail(ack.parse::<InitFail>().map(|f| f.reason).unwrap_or(0))),
            k => return Err(Error::Protocol(format!("unexpected packet {k} during init"))),
        };

        let mut event = TcpStream::connect_timeout(&addr, timeout)?;
        event.set_nodelay(true)?;
        event.set_read_timeout(Some(timeout))?;
        event.set_write_timeout(Some(timeout))?;
        send(&mut event, kind::INIT_EVENT_REQUEST, &InitEventRequest { connection_number })?;
        let eack = read_packet(&mut event)?;
        match eack.kind {
            kind::INIT_EVENT_ACK => {}
            kind::INIT_FAIL => return Err(Error::InitFail(eack.parse::<InitFail>().map(|f| f.reason).unwrap_or(0))),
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
                        if let Ok(e) = p.parse::<Event>() {
                            let mut q = ev2.lock().unwrap();
                            q.push_back(e);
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
        let request = OperationRequest {
            data_phase: if out.is_some() { data_phase::OUT } else { data_phase::NONE_OR_IN },
            code: op,
            transaction_id: tid,
            params: params.to_vec(),
        };
        send(&mut self.cmd, kind::OPERATION_REQUEST, &request)?;

        if let Some(d) = out {
            send(&mut self.cmd, kind::START_DATA, &StartData { transaction_id: tid, total_length: d.len() as u64 })?;
            send_data(&mut self.cmd, kind::END_DATA, tid, d)?;
        }

        let mut data = Vec::new();
        loop {
            let p = read_packet(&mut self.cmd)?;
            match p.kind {
                kind::START_DATA => {
                    let total = p.parse::<StartData>().map(|s| s.total_length).unwrap_or(0);
                    data.reserve(total.min(MAX_PACKET as u64) as usize);
                }
                kind::DATA | kind::END_DATA => {
                    let (payload, _) = parse_prefix::<DataHeader>(&p.body)?;
                    data.extend_from_slice(payload);
                }
                kind::OPERATION_RESPONSE => {
                    let r = p.parse::<OperationResponse>()?;
                    return Ok(Response { code: r.code, params: r.params, data });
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
