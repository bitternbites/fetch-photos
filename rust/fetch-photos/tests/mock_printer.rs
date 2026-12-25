//! End-to-end test against a fake SELPHY QX20 that speaks CPNP like the real
//! one.

use deku::{DekuContainerRead, DekuContainerWrite};
use fetch_photos::print_image::{jpeg_size, prepare, Layout, Paper};
use fetch_photos::selphy::{
    cmd, print_jpeg, request, Header, ImageSlice, JobControl, PrintError, PrinterOptions, Stage,
    StartJobReply, HEADER_LEN, IMAGE_SLICE_LEN, PAPER_PICK_WAIT,
};
use std::io::{Read, Write};
use std::net::{TcpListener, UdpSocket};
use std::sync::atomic::AtomicBool;
use std::thread;
use std::time::Duration;

fn reply(h: &Header, job: u16, body: &[u8]) -> Vec<u8> {
    let mut out = Header {
        command: h.command | 0x8000,
        reserved: 0,
        sequence: h.sequence,
        job,
        length: body.len() as u32,
    }
    .to_bytes()
    .unwrap();
    out.extend_from_slice(body);
    out
}

fn udp_status(error: u32) -> Vec<u8> {
    let mut b = vec![0u8; 0x100];
    b[68..72].copy_from_slice(&error.to_le_bytes());
    for (i, v) in [644u16, 768, 848, 826].iter().enumerate() {
        b[132 + 2 * i..134 + 2 * i].copy_from_slice(&v.to_le_bytes());
    }
    b
}

fn job_status(error: u32, req: u32, off: u32, len: u32) -> Vec<u8> {
    let mut b = vec![0u8; 0x40];
    b[12..16].copy_from_slice(&error.to_le_bytes());
    b[16..20].copy_from_slice(&req.to_le_bytes());
    b[24..28].copy_from_slice(&off.to_le_bytes());
    b[28..32].copy_from_slice(&len.to_le_bytes());
    b
}

struct Received {
    paper: u16,
    jpeg: Vec<u8>,
    ended: bool,
}

/// Serves one print job. With `busy_first` the printer asks once to remove the
/// last sheet, and with `fail_with` it reports that code once the image is
/// requested.
fn serve(udp: UdpSocket, tcp: TcpListener, busy_first: bool, fail_with: Option<u32>) -> Received {
    let mut buf = vec![0u8; 8192];
    let mut busy = busy_first;
    let port = tcp.local_addr().unwrap().port();
    loop {
        let (n, from) = udp.recv_from(&mut buf).unwrap();
        let (_, h) = Header::from_bytes((&buf[..n], 0)).unwrap();
        let body = match h.command {
            cmd::DISCOVER | cmd::FLUSH => vec![0; 4],
            cmd::ID => b"\0\0MFG:Canon;MDL:SELPHY QX20;CMD:Raster3;".to_vec(),
            cmd::STATUS => {
                let e = if busy { PAPER_PICK_WAIT } else { 0 };
                busy = false;
                udp_status(e)
            }
            cmd::START_TCP => {
                assert_eq!(n - HEADER_LEN, 0x188);
                StartJobReply { port }.to_bytes().unwrap()
            }
            other => panic!("unexpected UDP command 0x{other:X}"),
        };
        udp.send_to(
            &reply(&h, if h.command == cmd::START_TCP { 5 } else { 0 }, &body),
            from,
        )
        .unwrap();
        if h.command == cmd::START_TCP {
            break;
        }
    }

    let (mut s, _) = tcp.accept().unwrap();
    let mut got = Received {
        paper: 0,
        jpeg: Vec::new(),
        ended: false,
    };
    let mut file_size = 0usize;
    // What the printer asks next.
    let mut state = request::START_PRINT;
    let mut pending: Vec<u8> = Vec::new();
    let mut expect = 0usize;
    loop {
        let mut h = [0u8; HEADER_LEN];
        if s.read_exact(&mut h).is_err() {
            return got;
        }
        let (_, h) = Header::from_bytes((&h, 0)).unwrap();
        assert_eq!(h.job, 5);
        let mut body = vec![0u8; h.length as usize];
        s.read_exact(&mut body).unwrap();
        let answer = match h.command {
            cmd::STATUS => match (state, fail_with) {
                (request::PRINT_DATA, Some(code)) => job_status(code, 0, 0, 0),
                (request::PRINT_DATA, None) if got.jpeg.is_empty() && expect == 0 => {
                    expect = 16;
                    job_status(0, state, 0, 16)
                }
                (request::PRINT_DATA, None) => job_status(0, state, 0, file_size as u32),
                (req, _) => job_status(0, req, 0, 0),
            },
            cmd::DATA => {
                assert!(body.len() <= 4096, "data packets carry at most 4096 bytes");
                match state {
                    request::START_PRINT => {
                        let (_, c) = JobControl::from_bytes((&body, 0)).unwrap();
                        assert_eq!((c.code, c.images, c.overcoat), (0, 1, 2));
                        got.paper = c.paper;
                        state = request::PRINT_DATA;
                    }
                    request::PRINT_DATA => {
                        pending.extend_from_slice(&body);
                        if pending.len() >= IMAGE_SLICE_LEN {
                            let (_, slice) =
                                ImageSlice::from_bytes((&pending[..IMAGE_SLICE_LEN], 0)).unwrap();
                            file_size = slice.file_size as usize;
                            if pending.len() == IMAGE_SLICE_LEN + slice.length as usize {
                                let data = pending[IMAGE_SLICE_LEN..].to_vec();
                                pending.clear();
                                if slice.length == 16 {
                                    assert_eq!(data.len(), 16);
                                    // After the tiny slice, the whole file is asked for.
                                    expect = 1;
                                } else {
                                    got.jpeg = data;
                                    state = request::END_PRINT;
                                }
                            }
                        }
                    }
                    request::END_PRINT => {
                        let (_, c) = JobControl::from_bytes((&body, 0)).unwrap();
                        assert_eq!(c.code, 3);
                        got.ended = true;
                    }
                    _ => unreachable!(),
                }
                Vec::new()
            }
            other => panic!("unexpected TCP command 0x{other:X}"),
        };
        s.write_all(&reply(&h, 5, &answer)).unwrap();
        if got.ended {
            return got;
        }
    }
}

fn photo() -> Vec<u8> {
    let img = image::RgbImage::from_fn(1600, 1067, |x, y| {
        image::Rgb([(x % 256) as u8, (y % 256) as u8, 90])
    });
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 90)
        .encode_image(&img)
        .unwrap();
    out
}

fn printer(
    busy_first: bool,
    fail_with: Option<u32>,
) -> (PrinterOptions, thread::JoinHandle<Received>) {
    let udp = UdpSocket::bind("127.0.0.1:0").unwrap();
    let tcp = TcpListener::bind("127.0.0.1:0").unwrap();
    let opts = PrinterOptions {
        host: "127.0.0.1".into(),
        port: udp.local_addr().unwrap().port(),
        timeout: Duration::from_secs(5),
        sheet_deadline: Duration::from_secs(10),
        job_deadline: Duration::from_secs(20),
        status_cooldown: Duration::from_millis(5),
    };
    (
        opts,
        thread::spawn(move || serve(udp, tcp, busy_first, fail_with)),
    )
}

#[test]
fn photo_printed_on_card_paper() {
    let jpeg = prepare(&photo(), Paper::Card, Layout::Fit).unwrap();
    assert_eq!(jpeg_size(&jpeg), Some((644, 826)));
    let (opts, server) = printer(true, None);
    let mut stages = Vec::new();
    let model = print_jpeg(
        &opts,
        &jpeg,
        Paper::Card,
        &AtomicBool::new(false),
        &mut |s| stages.push(s),
    )
    .unwrap();
    assert!(model.contains("SELPHY QX20"), "{model}");
    let got = server.join().unwrap();
    assert_eq!(got.paper, 18);
    assert!(got.jpeg == jpeg, "the printer got the exact JPEG");
    assert!(got.ended);
    assert!(
        stages.contains(&Stage::RemoveSheet),
        "waited for the last sheet: {stages:?}"
    );
    assert_eq!(stages.last(), Some(&Stage::Printing));
}

#[test]
fn print_failed_with_printer_error() {
    let jpeg = prepare(&photo(), Paper::Square, Layout::Fit).unwrap();
    let (opts, server) = printer(false, Some(0x00FF_0001));
    let err = print_jpeg(
        &opts,
        &jpeg,
        Paper::Square,
        &AtomicBool::new(false),
        &mut |_| {},
    )
    .unwrap_err();
    assert!(matches!(err, PrintError::Printer(0x00FF_0001)), "{err}");
    assert!(!err.retryable());
    drop(server);
}

#[test]
fn print_retryable_when_no_printer_answers() {
    // The socket is bound but never answers.
    let udp = UdpSocket::bind("127.0.0.1:0").unwrap();
    let opts = PrinterOptions {
        host: "127.0.0.1".into(),
        port: udp.local_addr().unwrap().port(),
        timeout: Duration::from_millis(200),
        ..PrinterOptions::default()
    };
    let jpeg = prepare(&photo(), Paper::Card, Layout::Fit).unwrap();
    let err = print_jpeg(
        &opts,
        &jpeg,
        Paper::Card,
        &AtomicBool::new(false),
        &mut |_| {},
    )
    .unwrap_err();
    assert!(err.retryable(), "{err}");
}

#[test]
fn queued_photo_printed_by_engine() {
    use fetch_photos::core::{PrintFile, UiMsg};
    use fetch_photos::runtime::{Config, Engine};
    use std::time::Instant;

    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("a.jpg");
    std::fs::write(&path, photo()).unwrap();
    let (opts, server) = printer(false, None);
    let mut config = Config::new(dir.path());
    config.printer = opts;
    let engine = Engine::start(config);
    engine.dispatch(UiMsg::PrinterNetwork { ready: true });
    engine.dispatch(UiMsg::Print {
        files: vec![PrintFile {
            path: path.to_string_lossy().into_owned(),
            name: "a.jpg".into(),
            layout: Layout::Fit,
        }],
        paper: Paper::Card,
    });
    let start = Instant::now();
    while engine.with_model(|m| m.print.open || m.print.ok + m.print.failed == 0) {
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "print did not finish"
        );
        thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        engine.with_model(|m| (m.print.ok, m.print.status.to_string())),
        (1, "print_done(1)".to_string())
    );
    assert_eq!(jpeg_size(&server.join().unwrap().jpeg), Some((644, 826)));
    assert!(!path.exists(), "the copy is removed after printing");
}
