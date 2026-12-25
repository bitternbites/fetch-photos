//! Fetch Photos: pull photos and movies from a Sony ZV-E10 over Wi-Fi (PTP/IP).

pub mod camera;
pub mod core;
pub mod runtime;
pub mod print_image;
pub mod selphy;
pub mod similar;
pub mod ptp;
pub mod ptpip;
pub mod qr;
pub mod ssdp;

#[cfg(target_os = "android")]
mod android;

pub use camera::{Camera, Options, STORAGE_MEDIA_1, VIRTUAL_MEDIA_1};
pub use ptpip::{Error, Result};
