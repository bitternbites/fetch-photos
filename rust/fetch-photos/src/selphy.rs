//! Prints on a Canon SELPHY QX20 over Wi-Fi with CPNP, Canon's network
//! printing protocol. The printer runs its own access point and takes UDP for
//! discovery, status and opening a job, then TCP for the job itself, where the
//! printer asks for data and the client answers.
//!
//! The layouts follow the public notes at github.com/Crocmagnon/selphy-qx20,
//! which are Unlicense, and selphy_go. Headers are big-endian, and job payloads
//! are little-endian.

use crate::print_image::{jpeg_size, Paper};
use crate::text;
use crate::text::Text;
use deku::prelude::*;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub const CPNP_PORT: u16 = 8609;
pub const DEFAULT_HOST: &str = "192.168.0.1";
/// Largest payload of one data packet.
const MAX_DATA: usize = 4096;
const PRINTER_TIMEOUT: Duration = Duration::from_secs(5);
/// How long the previous sheet may wait to be taken out.
const SHEET_DEADLINE: Duration = Duration::from_secs(120);
const JOB_DEADLINE: Duration = Duration::from_secs(300);
const STATUS_COOLDOWN: Duration = Duration::from_millis(250);
/// The wait between status checks while the previous sheet is still in.
const SHEET_COOLDOWN: Duration = Duration::from_secs(1);

pub mod cmd {
    pub const DISCOVER: u16 = 0x101;
    pub const START_TCP: u16 = 0x110;
    pub const STATUS: u16 = 0x120;
    pub const DATA: u16 = 0x121;
    pub const ID: u16 = 0x130;
    pub const FLUSH: u16 = 0x151;
}

/// What the printer asks for next, in the job status.
pub mod request {
    pub const START_PRINT: u32 = 0x10000;
    pub const PRINT_DATA: u32 = 0x20000;
    pub const END_PRINT: u32 = 0x30000;
}

/// Error codes with nothing in the upper 16 bits are informational.
pub const ERROR_MASK: u32 = 0xFFFF_0000;
/// The last print is done and its sheet is waiting to be taken out.
pub const PAPER_PICK_WAIT: u32 = 0x10A;
/// The glossy overcoat finish.
pub const OVERCOAT_GLOSSY: u8 = 2;

pub const HEADER_LEN: usize = 16;

pub const JOB_CONTROL_LEN: usize = 64;

pub const IMAGE_SLICE_LEN: usize = 104;

/// Every CPNP packet starts with this. `command` has bit 15 set in
/// responses, `sequence` is echoed in the response, and `job` comes from the
/// response to opening a job and is 0 over UDP.
#[derive(Debug, Clone, Copy, PartialEq, Eq, DekuRead, DekuWrite)]
#[deku(endian = "big", magic = b"CPNP")]
pub struct Header {
    pub command: u16,
    pub reserved: u16,
    pub sequence: u16,
    pub job: u16,
    pub length: u32,
}

/// The printer's state as UDP status reports it, before a job.
#[derive(Debug, Clone, PartialEq, Eq, DekuRead, DekuWrite)]
#[deku(endian = "little")]
pub struct UdpStatus {
    #[deku(pad_bytes_before = "68")]
    pub error: u32,
    #[deku(pad_bytes_before = "60")]
    pub min_width: u16,
    pub min_height: u16,
    pub max_width: u16,
    pub max_height: u16,
}

/// The job's state as TCP status reports it.
#[derive(Debug, Clone, PartialEq, Eq, DekuRead, DekuWrite)]
#[deku(endian = "little")]
pub struct JobStatus {
    #[deku(pad_bytes_before = "8")]
    pub device_status: u16,
    #[deku(pad_bytes_before = "2")]
    pub error: u32,
    pub request: u32,
    #[deku(pad_bytes_before = "4")]
    pub offset: u32,
    pub length: u32,
}

/// The request that opens a job and says who prints what, in UTF-16BE padded
/// with NUL.
#[derive(Debug, Clone, PartialEq, Eq, DekuRead, DekuWrite)]
pub struct StartJob {
    #[deku(pad_bytes_before = "8")]
    pub app: [u8; 64],
    pub user: [u8; 64],
    pub file: [u8; 256],
}

/// The response to opening a job, with the job's TCP port in big-endian like
/// the header.
#[derive(Debug, Clone, PartialEq, Eq, DekuRead, DekuWrite)]
#[deku(endian = "big")]
pub struct StartJobReply {
    #[deku(pad_bytes_before = "4")]
    pub port: u16,
}

/// The 64-byte answer to the start-print and end-print requests, where `code`
/// is 0 to start and 3 to end.
#[derive(Debug, Clone, PartialEq, Eq, Default, DekuRead, DekuWrite)]
#[deku(endian = "little")]
pub struct JobControl {
    #[deku(pad_bytes_before = "2")]
    pub code: u8,
    #[deku(pad_bytes_before = "1")]
    pub size: u32,
    #[deku(pad_bytes_before = "4")]
    pub images: u16,
    pub paper: u16,
    #[deku(pad_bytes_after = "47")]
    pub overcoat: u8,
}

/// The 104-byte header in front of each slice of the JPEG. `code` is always
/// 1, and `size` counts this header plus the slice.
#[derive(Debug, Clone, PartialEq, Eq, Default, DekuRead, DekuWrite)]
#[deku(endian = "little")]
pub struct ImageSlice {
    #[deku(pad_bytes_before = "2")]
    pub code: u8,
    #[deku(pad_bytes_before = "1")]
    pub size: u32,
    #[deku(pad_bytes_before = "4")]
    pub images: u16,
    #[deku(pad_bytes_before = "6")]
    pub file_size: u32,
    pub width: u32,
    pub height: u32,
    #[deku(pad_bytes_before = "64")]
    pub offset: u32,
    pub length: u32,
}

#[derive(Debug, thiserror::Error)]
pub enum PrintError {
    #[error("printer link lost ({0})")]
    Io(io::Error),
    /// Nothing answered, so the phone is not on the printer's Wi-Fi or the
    /// printer sleeps.
    #[error("no printer answered")]
    NoPrinter,
    /// A real printer error has the upper 16 bits set, and the printer then
    /// needs a power cycle.
    #[error("printer error 0x{0:X}")]
    Printer(u32),
    /// The printer stayed busy, usually because the last sheet was never taken
    /// out.
    #[error("printer stayed busy (0x{0:X})")]
    Busy(u32),
    #[error("image {width}x{height} is outside the printable area")]
    Bounds { width: u32, height: u32 },
    #[error("unexpected printer answer: {0}")]
    Protocol(String),
    #[error("print timed out")]
    Timeout,
    #[error("print cancelled")]
    Cancelled,
}

impl PrintError {
    /// Says what went wrong in words the app shows.
    pub fn text(&self) -> Text {
        match self {
            PrintError::Io(e) => text!("printer_link_lost", e.to_string()),
            PrintError::NoPrinter => text!("printer_not_found"),
            PrintError::Printer(code) => text!("printer_error", format!("0x{code:X}")),
            PrintError::Busy(code) => text!("printer_busy", format!("0x{code:X}")),
            PrintError::Bounds { width, height } => text!("printer_bounds", *width, *height),
            PrintError::Protocol(s) => text!("printer_protocol", s),
            PrintError::Timeout => text!("printer_timeout"),
            PrintError::Cancelled => text!("print_cancelled"),
        }
    }
}

type Result<T> = std::result::Result<T, PrintError>;

impl PrintError {
    /// Tells whether trying again after reconnecting may help.
    pub fn retryable(&self) -> bool {
        matches!(self, PrintError::Io(_) | PrintError::NoPrinter)
    }
}

/// A timeout means the printer did not answer, which reads better as no
/// printer than as a broken link.
impl From<io::Error> for PrintError {
    fn from(e: io::Error) -> Self {
        match e.kind() {
            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => PrintError::NoPrinter,
            _ => PrintError::Io(e),
        }
    }
}

/// Where the job is, for the status line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Connecting,
    /// The previous sheet is still in the printer.
    RemoveSheet,
    /// Gives the percent of the image sent.
    Sending(u8),
    Printing,
}

/// Where the printer is and how long to wait for it. `sheet_deadline` bounds
/// the wait for the previous sheet to be taken out, and `job_deadline` bounds
/// one whole job.
#[derive(Debug, Clone)]
pub struct PrinterOptions {
    pub host: String,
    pub port: u16,
    pub timeout: Duration,
    pub sheet_deadline: Duration,
    pub job_deadline: Duration,
    pub status_cooldown: Duration,
}

impl Default for PrinterOptions {
    fn default() -> Self {
        PrinterOptions {
            host: DEFAULT_HOST.into(),
            port: CPNP_PORT,
            timeout: PRINTER_TIMEOUT,
            sheet_deadline: SHEET_DEADLINE,
            job_deadline: JOB_DEADLINE,
            status_cooldown: STATUS_COOLDOWN,
        }
    }
}

struct Link {
    udp: UdpSocket,
    tcp: Option<TcpStream>,
    seq: u16,
    job: u16,
}

impl Link {
    fn packet(&mut self, command: u16, payload: &[u8]) -> Result<Vec<u8>> {
        self.seq = self.seq.wrapping_add(1);
        let header = Header {
            command,
            reserved: 0,
            sequence: self.seq,
            job: self.job,
            length: payload.len() as u32,
        };
        let mut p = header.to_bytes().map_err(bad)?;
        p.extend_from_slice(payload);
        Ok(p)
    }

    /// Sends one command and returns the reply's header and payload.
    fn call(&mut self, command: u16, payload: &[u8]) -> Result<(Header, Vec<u8>)> {
        let p = self.packet(command, payload)?;
        if let Some(tcp) = self.tcp.as_mut() {
            tcp.write_all(&p)?;
            let mut h = [0u8; HEADER_LEN];
            tcp.read_exact(&mut h)?;
            let (_, header) = Header::from_bytes((&h, 0)).map_err(bad)?;
            if header.length as usize > 1 << 20 {
                return Err(PrintError::Protocol(format!(
                    "reply of {} bytes",
                    header.length
                )));
            }
            let mut body = vec![0u8; header.length as usize];
            tcp.read_exact(&mut body)?;
            return Ok((header, body));
        }
        self.udp.send(&p)?;
        let mut buf = vec![0u8; 8192];
        let n = self.udp.recv(&mut buf)?;
        let (_, header) = Header::from_bytes((&buf[..n], 0)).map_err(bad)?;
        Ok((header, buf[HEADER_LEN.min(n)..n].to_vec()))
    }
}

fn utf16be<const N: usize>(s: &str) -> [u8; N] {
    let mut out = [0u8; N];
    for (i, b) in s
        .encode_utf16()
        .flat_map(u16::to_be_bytes)
        .take(N)
        .enumerate()
    {
        out[i] = b;
    }
    out
}

fn bad(e: DekuError) -> PrintError {
    PrintError::Protocol(e.to_string())
}

/// Prints one JPEG from `print_image::prepare` on `paper`, borderless and
/// glossy, and returns the printer's model line.
pub fn print_jpeg(
    opts: &PrinterOptions,
    jpeg: &[u8],
    paper: Paper,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(Stage),
) -> Result<String> {
    let (width, height) =
        jpeg_size(jpeg).ok_or_else(|| PrintError::Protocol("not a JPEG".into()))?;
    progress(Stage::Connecting);
    let addr = (opts.host.as_str(), opts.port)
        .to_socket_addrs()?
        .next()
        .ok_or(PrintError::NoPrinter)?;
    let udp = UdpSocket::bind("0.0.0.0:0")?;
    udp.set_read_timeout(Some(opts.timeout))?;
    udp.connect(addr)?;
    let mut link = Link {
        udp,
        tcp: None,
        seq: 0,
        job: 0,
    };
    link.call(cmd::DISCOVER, &[])?;
    let (_, id) = link.call(cmd::ID, &[0; 4])?;
    let model = String::from_utf8_lossy(id.get(2..).unwrap_or_default())
        .trim_matches('\0')
        .to_string();

    // Informational states, such as the last sheet not taken out yet, are
    // waited out.
    let deadline = Instant::now() + opts.sheet_deadline;
    let status = loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(PrintError::Cancelled);
        }
        let (_, body) = link.call(cmd::STATUS, &[])?;
        let (_, s) = UdpStatus::from_bytes((&body, 0)).map_err(bad)?;
        if s.error & ERROR_MASK != 0 {
            return Err(PrintError::Printer(s.error));
        }
        if s.error == 0 {
            break s;
        }
        if Instant::now() > deadline {
            return Err(PrintError::Busy(s.error));
        }
        progress(Stage::RemoveSheet);
        std::thread::sleep(SHEET_COOLDOWN.min(opts.status_cooldown * 4));
    };
    let fits = |v: u32, lo: u16, hi: u16| lo as u32 <= v && v <= hi as u32;
    if !(fits(width, status.min_width, status.max_width)
        && fits(height, status.min_height, status.max_height))
    {
        return Err(PrintError::Bounds { width, height });
    }
    link.call(cmd::FLUSH, &[0; 4])?;
    let start = StartJob {
        app: utf16be("Fetch Photos"),
        user: utf16be("user"),
        file: utf16be("photo.jpg"),
    };
    let (header, body) = link.call(cmd::START_TCP, &start.to_bytes().map_err(bad)?)?;
    let (_, reply) = StartJobReply::from_bytes((&body, 0)).map_err(bad)?;
    if reply.port == 0 {
        return Err(PrintError::Protocol(
            "printer gave no job port; restart it".into(),
        ));
    }
    link.job = header.job;
    let tcp = TcpStream::connect_timeout(&SocketAddr::new(addr.ip(), reply.port), opts.timeout)?;
    tcp.set_read_timeout(Some(opts.timeout * 6))?;
    tcp.set_write_timeout(Some(opts.timeout * 6))?;
    tcp.set_nodelay(true)?;
    link.tcp = Some(tcp);

    let deadline = Instant::now() + opts.job_deadline;
    let mut last: Option<Vec<u8>> = None;
    let mut sent = 0usize;
    while Instant::now() < deadline {
        let (_, body) = link.call(cmd::STATUS, &[])?;
        if last.as_ref() == Some(&body) {
            std::thread::sleep(opts.status_cooldown);
            continue;
        }
        let (_, s) = JobStatus::from_bytes((&body, 0)).map_err(bad)?;
        last = Some(body);
        if s.error & ERROR_MASK != 0 {
            return Err(PrintError::Printer(s.error));
        }
        if s.request & 0xFF != 0 {
            return Err(PrintError::Protocol(
                "printer asked for overcoat data".into(),
            ));
        }
        // Once the image is sent, the job cannot be taken back.
        if sent == 0 && cancel.load(Ordering::Relaxed) {
            return Err(PrintError::Cancelled);
        }
        match s.request {
            0 => std::thread::sleep(opts.status_cooldown),
            request::START_PRINT => {
                let c = JobControl {
                    code: 0,
                    size: JOB_CONTROL_LEN as u32,
                    images: 1,
                    paper: paper.code(),
                    overcoat: OVERCOAT_GLOSSY,
                };
                link.call(cmd::DATA, &c.to_bytes().map_err(bad)?)?;
            }
            request::PRINT_DATA => {
                let (off, len) = (s.offset as usize, s.length as usize);
                if off > jpeg.len() || len > 64 << 20 {
                    return Err(PrintError::Protocol(format!("data request {off}+{len}")));
                }
                let slice = ImageSlice {
                    code: 1,
                    size: (IMAGE_SLICE_LEN + len) as u32,
                    images: 1,
                    file_size: jpeg.len() as u32,
                    width,
                    height,
                    offset: off as u32,
                    length: len as u32,
                };
                let mut chunk = slice.to_bytes().map_err(bad)?;
                let end = (off + len).min(jpeg.len());
                chunk.extend_from_slice(&jpeg[off..end]);
                chunk.resize(IMAGE_SLICE_LEN + len, 0);
                for (i, part) in chunk.chunks(MAX_DATA).enumerate() {
                    link.call(cmd::DATA, part)?;
                    let done =
                        (off + (i * MAX_DATA).saturating_sub(IMAGE_SLICE_LEN)).min(jpeg.len());
                    if len > 1024 {
                        progress(Stage::Sending((done * 100 / jpeg.len().max(1)) as u8));
                    }
                }
                sent = sent.max(end);
            }
            request::END_PRINT => {
                let c = JobControl {
                    code: 3,
                    size: JOB_CONTROL_LEN as u32,
                    ..Default::default()
                };
                link.call(cmd::DATA, &c.to_bytes().map_err(bad)?)?;
                progress(Stage::Printing);
                return Ok(model);
            }
            other => return Err(PrintError::Protocol(format!("unknown request 0x{other:X}"))),
        }
    }
    Err(PrintError::Timeout)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layouts_encoded_as_protocol_notes() {
        let h = Header {
            command: cmd::STATUS,
            reserved: 0,
            sequence: 7,
            job: 2,
            length: 4,
        }
        .to_bytes()
        .unwrap();
        assert_eq!(
            h,
            [b'C', b'P', b'N', b'P', 0x01, 0x20, 0, 0, 0, 7, 0, 2, 0, 0, 0, 4]
        );
        let c = JobControl {
            code: 0,
            size: 64,
            images: 1,
            paper: 18,
            overcoat: 2,
        }
        .to_bytes()
        .unwrap();
        assert_eq!(c.len(), JOB_CONTROL_LEN);
        assert_eq!((c[4], c[12], c[14], c[16]), (64, 1, 18, 2));
        let s = ImageSlice {
            code: 1,
            size: 120,
            images: 1,
            file_size: 1000,
            width: 644,
            height: 826,
            offset: 5,
            length: 16,
        }
        .to_bytes()
        .unwrap();
        assert_eq!(s.len(), IMAGE_SLICE_LEN);
        assert_eq!((s[2], s[12]), (1, 1));
        assert_eq!(u32::from_le_bytes(s[0x14..0x18].try_into().unwrap()), 1000);
        assert_eq!(u32::from_le_bytes(s[0x18..0x1C].try_into().unwrap()), 644);
        assert_eq!(u32::from_le_bytes(s[0x60..0x64].try_into().unwrap()), 5);
        assert_eq!(
            StartJob {
                app: [0; 64],
                user: [0; 64],
                file: [0; 256]
            }
            .to_bytes()
            .unwrap()
            .len(),
            0x188
        );
        let mut status = vec![0u8; 140];
        status[132..140].copy_from_slice(&[0x84, 2, 0, 3, 0x50, 3, 0x3A, 3]);
        let (_, u) = UdpStatus::from_bytes((&status, 0)).unwrap();
        assert_eq!(
            (u.min_width, u.min_height, u.max_width, u.max_height),
            (644, 768, 848, 826)
        );
    }
}
