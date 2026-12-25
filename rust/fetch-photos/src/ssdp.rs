//! Minimal SSDP search used to find the camera when its address is unknown.

use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};
use std::time::{Duration, Instant};

const SEARCH_TARGETS: [&str; 2] = ["urn:schemas-sony-com:service:DigitalImaging:1", "ssdp:all"];
const SSDP_GROUP: Ipv4Addr = Ipv4Addr::new(239, 255, 255, 250);
const SSDP_PORT: u16 = 1900;
const ANSWER_TIMEOUT: Duration = Duration::from_millis(300);
const SEARCH_PERIOD: Duration = Duration::from_secs(1);

/// Sends M-SEARCH every second until `timeout` and returns the host of the
/// first LOCATION header seen.
pub fn discover(timeout: Duration) -> std::io::Result<Option<String>> {
    let sock = UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0))?;
    sock.set_multicast_ttl_v4(2)?;
    sock.set_read_timeout(Some(ANSWER_TIMEOUT))?;
    let dest = SocketAddrV4::new(SSDP_GROUP, SSDP_PORT);
    let deadline = Instant::now() + timeout;
    let mut buf = [0u8; 2048];
    let mut next_send = Instant::now();
    while Instant::now() < deadline {
        if Instant::now() >= next_send {
            for st in SEARCH_TARGETS {
                let msg = format!(
                    "M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nMAN: \"ssdp:discover\"\r\nMX: 2\r\nST: {st}\r\n\r\n"
                );
                let _ = sock.send_to(msg.as_bytes(), dest);
            }
            next_send = Instant::now() + SEARCH_PERIOD;
        }
        match sock.recv_from(&mut buf) {
            Ok((n, _from)) => {
                let text = String::from_utf8_lossy(&buf[..n]);
                if let Some(host) = location_host(&text) {
                    return Ok(Some(host));
                }
            }
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut => {}
            Err(e) => return Err(e),
        }
    }
    Ok(None)
}

/// Extracts the host from a header such as
/// `LOCATION: http://192.168.122.1:64321/dd.xml`.
pub fn location_host(resp: &str) -> Option<String> {
    for line in resp.lines() {
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        if k.trim().eq_ignore_ascii_case("location") {
            let v = v.trim();
            let rest = v.strip_prefix("http://").unwrap_or(v);
            let hostport = rest.split('/').next()?;
            let host = hostport.split(':').next()?;
            if !host.is_empty() {
                return Some(host.to_string());
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    #[test]
    fn location_host_parsed_from_header() {
        let r = "HTTP/1.1 200 OK\r\nCACHE-CONTROL: max-age=1800\r\nLOCATION: http://192.168.122.1:64321/dd.xml\r\n\r\n";
        assert_eq!(super::location_host(r).as_deref(), Some("192.168.122.1"));
    }
}
