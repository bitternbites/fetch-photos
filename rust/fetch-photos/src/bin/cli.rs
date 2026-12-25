//! Desktop test tool. Connect a laptop to the camera's DIRECT-xxxx Wi-Fi, then:
//!   fetch-photos-cli discover
//!   fetch-photos-cli list  <camera-ip>
//!   fetch-photos-cli get   <camera-ip> <handle> <output-file>
//!   fetch-photos-cli thumb <camera-ip> <handle> <output-file>

use std::fs::OpenOptions;
use std::io::{Seek, SeekFrom, Write};
use std::time::Duration;
use fetch_photos::{Camera, Options};

const CHUNK: u32 = 3 * 1024 * 1024;

fn usage() -> ! {
    eprintln!("usage: fetch-photos-cli discover | list <ip> | get <ip> <handle> <out> | thumb <ip> <handle> <out>");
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
    let verbose = std::env::var("FETCH_PHOTOS_VERBOSE").is_ok();
    match args.first().map(String::as_str) {
        Some("discover") => match fetch_photos::ssdp::discover(Duration::from_secs(5)) {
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
                    Ok(oi) if !oi.is_folder() => println!("{h}\t{}\t{}\t{}", oi.filename, oi.compressed_size, oi.capture_date),
                    Ok(_) => {}
                    Err(e) => eprintln!("{h}: {e}"),
                }
            }
            if verbose {
                for l in cam.take_log() {
                    eprintln!("{l}");
                }
            }
            cam.close();
        }
        Some("get") if args.len() == 4 => {
            let handle: u32 = args[2].parse().unwrap_or_else(|_| usage());
            let mut f = OpenOptions::new().create(true).append(true).open(&args[3]).expect("open output");
            let mut offset = f.seek(SeekFrom::End(0)).unwrap();
            let mut cam = open(&args[1]);
            loop {
                let chunk = cam.read_chunk(handle, offset, CHUNK, None).unwrap_or_else(|e| {
                    eprintln!("stopped at {offset} bytes: {e} (run again to resume)");
                    std::process::exit(1)
                });
                f.write_all(&chunk).unwrap();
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
            std::fs::write(&args[3], t).unwrap();
            cam.close();
        }
        _ => usage(),
    }
}
