//! End-to-end test against a fake PTP/IP camera that answers like a ZV-E10.

use deku::DekuContainerWrite;
use fetch_photos::ptp::{DeviceInfoDataset, ObjectInfoDataset, PtpString, U16Array, U32Array};
use fetch_photos::ptpip::{
    kind, read_packet, send, send_data, write_packet, InitCommandAck, InitCommandRequest,
    InitEventRequest, OperationRequest, OperationResponse, StartData, Utf16z,
};
use fetch_photos::{Camera, Options, STORAGE_MEDIA_1};
use std::io::Write;
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;

fn u32a(v: &[u32]) -> Vec<u8> {
    U32Array::new(v).to_bytes().unwrap()
}

fn device_info() -> Vec<u8> {
    let mut b = DeviceInfoDataset {
        standard_version: 100,
        vendor_extension_id: 0x11,
        vendor_extension_version: 100,
        vendor_extension_desc: PtpString::new("Sony PTP Extensions"),
        operations: U16Array::new(&[
            0x1001, 0x1002, 0x1004, 0x1007, 0x1008, 0x1009, 0x100A, 0x100B, 0x101B, 0x9201, 0x9202,
            0x9210, 0x9212, 0x9219,
        ]),
        image_formats: U16Array::new(&[0x3801]),
        manufacturer: PtpString::new("Sony Corporation"),
        model: PtpString::new("ZV-E10"),
        ..Default::default()
    }
    .to_bytes()
    .unwrap();
    b.extend(PtpString::new("2.03").to_bytes().unwrap());
    b.extend(PtpString::new("0000").to_bytes().unwrap());
    b
}

fn object_info(name: &str, size: u32) -> Vec<u8> {
    let mut b = ObjectInfoDataset {
        storage_id: STORAGE_MEDIA_1,
        format: 0x3801,
        compressed_size: size,
        thumb_format: 0x3808,
        thumb_compressed_size: 3,
        thumb_width: 160,
        thumb_height: 120,
        image_width: 6000,
        image_height: 4000,
        image_bit_depth: 24,
        filename: PtpString::new(name),
        ..Default::default()
    }
    .to_bytes()
    .unwrap();
    b.extend(PtpString::new("20261225T101500").to_bytes().unwrap());
    b.extend(PtpString::new("").to_bytes().unwrap());
    b
}

fn file_bytes(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i * 31 % 251) as u8).collect()
}

fn send_response(s: &mut TcpStream, code: u16, tid: u32, data: Option<&[u8]>) {
    if let Some(d) = data {
        send(
            s,
            kind::START_DATA,
            &StartData {
                transaction_id: tid,
                total_length: d.len() as u64,
            },
        )
        .unwrap();
        // Split into a DATA and an END_DATA packet to exercise reassembly.
        let mid = d.len() / 2;
        send_data(s, kind::DATA, tid, &d[..mid]).unwrap();
        send_data(s, kind::END_DATA, tid, &d[mid..]).unwrap();
    }
    send(
        s,
        kind::OPERATION_RESPONSE,
        &OperationResponse {
            code,
            transaction_id: tid,
            params: vec![],
        },
    )
    .unwrap();
}

fn serve(listener: TcpListener, content: Vec<u8>, storage_calls: Arc<AtomicUsize>) {
    serve_session(&listener, &content, &storage_calls, None);
}

/// Serves one PTP/IP session. With `drop_after_chunks` the camera hangs up
/// after that many large-object replies, like Wi-Fi dropping mid-transfer.
fn serve_session(
    listener: &TcpListener,
    content: &[u8],
    storage_calls: &AtomicUsize,
    drop_after_chunks: Option<usize>,
) {
    let mut chunks_sent = 0usize;
    let mut deleted: Vec<u32> = Vec::new();
    let (mut cmd, _) = listener.accept().unwrap();
    let init = read_packet(&mut cmd).unwrap();
    assert_eq!(init.kind, kind::INIT_COMMAND_REQUEST);
    let request = init.parse::<InitCommandRequest>().unwrap();
    assert_eq!(request.name.to_string(), "Fetch Photos");
    let mut ack = InitCommandAck {
        connection_number: 7,
        guid: [0xAB; 16],
    }
    .to_bytes()
    .unwrap();
    ack.extend(Utf16z::new("ZV-E10").to_bytes().unwrap());
    ack.extend(0x0001_0000u32.to_le_bytes());
    write_packet(&mut cmd, kind::INIT_COMMAND_ACK, &ack).unwrap();

    let (mut ev, _) = listener.accept().unwrap();
    let er = read_packet(&mut ev).unwrap();
    assert_eq!(er.kind, kind::INIT_EVENT_REQUEST);
    assert_eq!(er.parse::<InitEventRequest>().unwrap().connection_number, 7);
    write_packet(&mut ev, kind::INIT_EVENT_ACK, &[]).unwrap();
    // The client must answer a keep-alive probe on the event channel.
    write_packet(&mut ev, kind::PROBE_REQUEST, &[]).unwrap();
    let pr = read_packet(&mut ev).unwrap();
    assert_eq!(pr.kind, kind::PROBE_RESPONSE);
    let _keep_event_open = ev;

    let thumb = vec![0xFF, 0xD8, 0xFF, 0xD9];
    loop {
        let p = match read_packet(&mut cmd) {
            Ok(p) => p,
            Err(_) => return,
        };
        assert_eq!(p.kind, kind::OPERATION_REQUEST);
        let OperationRequest {
            code: opc,
            transaction_id: tid,
            params,
            ..
        } = p.parse().unwrap();
        match opc {
            0x1001 => send_response(&mut cmd, 0x2001, tid, Some(&device_info())),
            0x9210 => {
                assert_eq!(params, vec![1, 1]);
                send_response(&mut cmd, 0x2001, tid, None)
            }
            0x9201 => {
                if params[0] < 3 {
                    send_response(&mut cmd, 0x2001, tid, Some(&[0u8; 8]))
                } else {
                    send_response(&mut cmd, 0x2001, tid, None)
                }
            }
            0x9202 => send_response(&mut cmd, 0x2001, tid, Some(&[0x2C, 0x01, 0, 0])),
            0x9212 => {
                assert_eq!(params, vec![2, 1, 0]);
                send_response(&mut cmd, 0x2001, tid, None)
            }
            0x1004 => {
                // The storage is not ready on the first call.
                if storage_calls.fetch_add(1, Ordering::SeqCst) == 0 {
                    send_response(&mut cmd, 0x2001, tid, Some(&u32a(&[])))
                } else {
                    send_response(&mut cmd, 0x2001, tid, Some(&u32a(&[STORAGE_MEDIA_1])))
                }
            }
            0x1007 => {
                let left: Vec<u32> = [33, 34]
                    .into_iter()
                    .filter(|h| !deleted.contains(h))
                    .collect();
                send_response(&mut cmd, 0x2001, tid, Some(&u32a(&left)))
            }
            // Handle 33 can be deleted, and 34 is protected.
            0x100B if params[0] == 33 => {
                deleted.push(33);
                send_response(&mut cmd, 0x2001, tid, None)
            }
            0x100B => send_response(&mut cmd, 0x200D, tid, None),
            0x1008 => {
                let name = if params[0] == 33 {
                    "DSC00033.JPG"
                } else {
                    "DSC00034.ARW"
                };
                send_response(
                    &mut cmd,
                    0x2001,
                    tid,
                    Some(&object_info(name, content.len() as u32)),
                )
            }
            0x100A => send_response(&mut cmd, 0x2001, tid, Some(&thumb)),
            // Like a camera that sends RAW files only in one piece, handle 34 is refused
            // by both partial reads but works with GetObject, and 35 is refused by all.
            0x9219 | 0x101B if params[0] != 33 => send_response(&mut cmd, 0x2002, tid, None),
            0x1009 if params[0] == 34 => send_response(&mut cmd, 0x2001, tid, Some(content)),
            0x1009 => send_response(&mut cmd, 0x2009, tid, None),
            0x9219 => {
                if Some(chunks_sent) == drop_after_chunks {
                    let _ = cmd.shutdown(std::net::Shutdown::Both);
                    return;
                }
                chunks_sent += 1;
                let off = params[1] as u64 | ((params[2] as u64) << 32);
                let max = params[3] as usize;
                let start = (off as usize).min(content.len());
                let end = (start + max).min(content.len());
                send_response(&mut cmd, 0x2001, tid, Some(&content[start..end]))
            }
            0x1003 => {
                send_response(&mut cmd, 0x2001, tid, None);
                let _ = cmd.flush();
                return;
            }
            _ => send_response(&mut cmd, 0x2005, tid, None),
        }
    }
}

#[test]
fn files_listed_and_downloaded_in_chunks() {
    fetch_photos::applog::install(false);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let content = file_bytes(7 * 1024 * 1024 + 123);
    let c2 = content.clone();
    let calls = Arc::new(AtomicUsize::new(0));
    let calls2 = calls.clone();
    let server = thread::spawn(move || serve(listener, c2, calls2));

    let mut opts = Options::new("127.0.0.1");
    opts.port = port;
    let mut cam = Camera::open(&opts).expect("open");
    assert_eq!(cam.model(), "ZV-E10");
    assert_eq!(cam.storages, vec![STORAGE_MEDIA_1]);
    assert!(
        calls.load(Ordering::SeqCst) >= 2,
        "storage poll should retry"
    );

    let handles = cam.list_handles().unwrap();
    assert_eq!(handles, vec![33, 34]);
    let oi = cam.object_info(34).unwrap();
    assert_eq!(oi.filename, "DSC00034.ARW");
    assert_eq!(cam.thumb(33).unwrap(), vec![0xFF, 0xD8, 0xFF, 0xD9]);

    // Download in 3 MB chunks, then "resume" from the middle.
    let chunk = 3 * 1024 * 1024u32;
    let mut got = Vec::new();
    loop {
        let c = cam
            .read_chunk(33, got.len() as u64, chunk, Some(content.len() as u64))
            .unwrap();
        let n = c.len();
        got.extend(c);
        if (n as u32) < chunk {
            break;
        }
    }
    assert_eq!(got.len(), content.len());
    assert!(got == content);
    let tail = cam.read_chunk(33, 3_000_000, chunk, None).unwrap();
    assert_eq!(&tail[..], &content[3_000_000..3_000_000 + chunk as usize]);

    // A file refused by the partial reads comes whole through GetObject.
    let whole = cam
        .read_chunk(34, 0, chunk, Some(content.len() as u64))
        .unwrap();
    assert!(whole == content);
    // A file refused by every read is an error naming the camera's answer...
    let err = cam.read_chunk(35, 0, chunk, None).unwrap_err().to_string();
    assert!(err.contains("0x2002"), "{err}");
    // ...and the fast path stays in use for other files.
    assert_eq!(
        cam.read_chunk(33, 0, chunk, None).unwrap().len(),
        chunk as usize
    );

    // A protected file is refused with its code, and another one goes away.
    assert!(cam.can_delete());
    let err = cam.delete(34).unwrap_err().to_string();
    assert!(err.contains("0x200D"), "{err}");
    cam.delete(33).unwrap();
    assert_eq!(cam.list_handles().unwrap(), vec![34]);

    let log = fetch_photos::applog::take();
    assert!(log.iter().any(|l| l.contains("to 0x9212")), "{log:?}");
    assert!(
        log.iter().any(|l| l.contains("and deletes true")),
        "{log:?}"
    );
    assert!(
        log.iter().any(|l| l.contains("retrying with 0x1009")),
        "{log:?}"
    );
    cam.close();
    server.join().unwrap();
}

#[test]
fn download_resumed_by_engine_after_disconnect() {
    use fetch_photos::core::UiMsg;
    use fetch_photos::runtime::{Config, Engine};
    use std::time::{Duration, Instant};

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let content = file_bytes(8 * 1024 * 1024 + 7);
    let c2 = content.clone();
    let server = thread::spawn(move || {
        // The storage is ready at once. The first session lists and drops
        // after one chunk, and the second one serves the rest.
        let calls = AtomicUsize::new(1);
        serve_session(&listener, &c2, &calls, Some(1));
        serve_session(&listener, &c2, &calls, None);
    });

    let dir = tempfile::TempDir::new().unwrap();
    let mut cfg = Config::new(dir.path());
    cfg.port = port;
    cfg.timer_scale = 0.02;
    let engine = Engine::start(cfg);
    engine.dispatch(UiMsg::Network {
        ready: true,
        hosts: vec!["127.0.0.1".into()],
    });
    engine.dispatch(UiMsg::Connect { hosts: vec![] });

    let deadline = Instant::now() + Duration::from_secs(20);
    while engine.with_model(|m| m.entries.len()) < 2 {
        assert!(
            Instant::now() < deadline,
            "listing timed out: {}",
            engine.view_json(0)
        );
        thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(engine.with_model(|m| m.handles[0]), 34, "newest first");
    engine
        .dispatch_json(r#"{"type":"download","handles":[33]}"#)
        .unwrap();

    let finished = loop {
        let f = engine.with_model(|m| m.finished.clone());
        if !f.is_empty() {
            break f;
        }
        assert!(
            Instant::now() < deadline,
            "download timed out: {}",
            engine.view_json(0)
        );
        thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(finished[0].filename, "DSC00033.JPG");
    let got = std::fs::read(&finished[0].path).unwrap();
    assert_eq!(got.len(), content.len());
    assert!(got == content, "resumed file must match byte for byte");

    engine.dispatch(UiMsg::GallerySaved {
        key: finished[0].key.clone(),
    });
    let start = Instant::now();
    while !engine.view_json(0).contains("\"saved\":true") {
        assert!(start.elapsed() < Duration::from_secs(5));
        thread::sleep(Duration::from_millis(10));
    }
    assert!(std::fs::read_to_string(dir.path().join("saved.txt"))
        .unwrap()
        .contains("DSC00033.JPG"));
    engine.dispatch(UiMsg::Disconnect);
    drop(engine);
    server.join().unwrap();
}

#[test]
fn preview_read_into_one_file_and_hidden_list_saved() {
    use fetch_photos::core::UiMsg;
    use fetch_photos::runtime::{Config, Engine};
    use std::time::{Duration, Instant};

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let content = file_bytes(4 * 1024 * 1024 + 11);
    let c2 = content.clone();
    let server = thread::spawn(move || {
        let calls = AtomicUsize::new(1);
        serve_session(&listener, &c2, &calls, None);
    });

    let dir = tempfile::TempDir::new().unwrap();
    std::fs::create_dir_all(dir.path().join("preview")).unwrap();
    std::fs::write(dir.path().join("preview").join("old.jpg"), b"old").unwrap();
    let mut cfg = Config::new(dir.path());
    cfg.port = port;
    cfg.timer_scale = 0.02;
    let engine = Engine::start(cfg);
    engine.dispatch(UiMsg::Network {
        ready: true,
        hosts: vec!["127.0.0.1".into()],
    });
    engine.dispatch(UiMsg::Connect { hosts: vec![] });

    let deadline = Instant::now() + Duration::from_secs(20);
    while engine.with_model(|m| m.entries.len()) < 2 {
        assert!(Instant::now() < deadline, "listing timed out");
        thread::sleep(Duration::from_millis(20));
    }
    engine
        .dispatch_json(r#"{"type":"preview","handle":33}"#)
        .unwrap();
    let path = loop {
        let p = engine.with_model(|m| m.preview.clone().filter(|p| p.ready));
        if let Some(p) = p {
            break p.path;
        }
        assert!(
            Instant::now() < deadline,
            "preview timed out: {}",
            engine.view_json(0)
        );
        thread::sleep(Duration::from_millis(20));
    };
    assert!(std::fs::read(&path).unwrap() == content);
    let previews: Vec<_> = std::fs::read_dir(dir.path().join("preview"))
        .unwrap()
        .flatten()
        .collect();
    assert_eq!(previews.len(), 1, "only the shown photo is kept");
    assert!(engine.with_model(|m| m.finished.is_empty() && m.saved.is_empty()));

    engine
        .dispatch_json(r#"{"type":"hide","handles":[33],"hidden":true}"#)
        .unwrap();
    let start = Instant::now();
    while !std::fs::read_to_string(dir.path().join("hidden.txt"))
        .unwrap_or_default()
        .contains("DSC00033.JPG")
    {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "hidden list not saved"
        );
        thread::sleep(Duration::from_millis(10));
    }
    engine.dispatch(UiMsg::Disconnect);
    drop(engine);
    server.join().unwrap();
}
