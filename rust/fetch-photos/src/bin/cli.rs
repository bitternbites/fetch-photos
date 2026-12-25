//! Desktop test tool. Connect a laptop to the camera's DIRECT-xxxx Wi-Fi and
//! run one of these, with FETCH_PHOTOS_VERBOSE set to see the camera's log.
//!
//!   fetch-photos-cli discover
//!   fetch-photos-cli list  <camera-ip>
//!   fetch-photos-cli get   <camera-ip> <handle> <output-file>
//!   fetch-photos-cli thumb <camera-ip> <handle> <output-file>

use fetch_photos::runtime::CHUNK;
use fetch_photos::{Camera, Options};
use std::fs::OpenOptions;
use std::io::{Seek, SeekFrom, Write};
use std::time::Duration;

const DISCOVER_TIMEOUT: Duration = Duration::from_secs(5);

fn usage() -> ! {
    eprintln!(
        "usage: fetch-photos-cli discover | list <ip> | get <ip> <handle> <out> \
         | thumb <ip> <handle> <out>"
    );
    std::process::exit(2)
}

fn open(ip: &str) -> Camera {
    match Camera::open(&Options::new(ip)) {
        Ok(c) => {
            eprintln!("connected: {}", c.model());
            c
        }
        Err(e) => {
            eprintln!("connect failed: {e}");
            std::process::exit(1)
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if std::env::var("FETCH_PHOTOS_VERBOSE").is_ok() {
        fetch_photos::applog::install(true);
    }
    match args.first().map(String::as_str) {
        Some("discover") => match fetch_photos::ssdp::discover(DISCOVER_TIMEOUT) {
            Ok(Some(h)) => println!("{h}"),
            Ok(None) => {
                eprintln!("no camera answered");
                std::process::exit(1)
            }
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1)
            }
        },
        Some("list") if args.len() == 2 => {
            let mut cam = open(&args[1]);
            let handles = cam.list_handles().unwrap_or_else(|e| {
                eprintln!("list failed: {e}");
                std::process::exit(1)
            });
            for h in handles {
                match cam.object_info(h) {
                    Ok(oi) if !oi.is_folder() => println!(
                        "{h}\t{}\t{}\t{}",
                        oi.filename, oi.compressed_size, oi.capture_date
                    ),
                    Ok(_) => {}
                    Err(e) => eprintln!("{h}: {e}"),
                }
            }
            cam.close();
        }
        Some("get") if args.len() == 4 => {
            let handle: u32 = args[2].parse().unwrap_or_else(|_| usage());
            let fail = |e: std::io::Error| -> ! {
                eprintln!("cannot write {}: {e}", args[3]);
                std::process::exit(1)
            };
            let mut f = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&args[3])
                .unwrap_or_else(|e| fail(e));
            let mut offset = f.seek(SeekFrom::End(0)).unwrap_or_else(|e| fail(e));
            let mut cam = open(&args[1]);
            loop {
                let chunk = cam
                    .read_chunk(handle, offset, CHUNK, None)
                    .unwrap_or_else(|e| {
                        eprintln!("stopped at {offset} bytes: {e} (run again to resume)");
                        std::process::exit(1)
                    });
                f.write_all(&chunk).unwrap_or_else(|e| fail(e));
                offset += chunk.len() as u64;
                eprint!("\r{} MB", offset / 1_000_000);
                if (chunk.len() as u32) < CHUNK {
                    break;
                }
            }
            eprintln!("\ndone: {offset} bytes");
            cam.close();
        }
        Some("thumb") if args.len() == 4 => {
            let handle: u32 = args[2].parse().unwrap_or_else(|_| usage());
            let mut cam = open(&args[1]);
            let t = cam.thumb(handle).unwrap_or_else(|e| {
                eprintln!("thumb failed: {e}");
                std::process::exit(1)
            });
            if let Err(e) = std::fs::write(&args[3], t) {
                eprintln!("cannot write {}: {e}", args[3]);
                std::process::exit(1)
            }
            cam.close();
        }
        _ => usage(),
    }
}
