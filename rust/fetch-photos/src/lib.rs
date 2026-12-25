//! Fetch Photos pulls photos and movies from a Sony ZV-E10 over Wi-Fi with
//! PTP/IP and prints them on a Canon SELPHY QX20.

pub mod applog;
pub mod camera;
pub mod core;
pub mod print_image;
pub mod ptp;
pub mod ptpip;
pub mod qr;
pub mod runtime;
pub mod selphy;
pub mod similar;
pub mod ssdp;
pub mod text;

#[cfg(target_os = "android")]
mod android;

pub use camera::{Camera, Options, STORAGE_MEDIA_1, VIRTUAL_MEDIA_1};
pub use ptpip::{Error, Result};
