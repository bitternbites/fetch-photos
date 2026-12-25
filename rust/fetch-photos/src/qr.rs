//! Parses the Wi-Fi QR code that Sony cameras show for Imaging Edge Mobile.
//!
//! Format seen on a ZV-E10: `W01:S:<id>;P:<password>;C:<model>;M:<mac>;`
//! The network name is then `DIRECT-<id>:<model>` (for example `DIRECT-u6E1:ZV-E10`).

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CameraQr {
    pub ssid: String,
    pub password: String,
    pub model: String,
    pub mac: String,
}

pub fn parse_camera_qr(text: &str) -> Option<CameraQr> {
    let body = text.trim().strip_prefix("W01:")?;
    let (mut s, mut p, mut c, mut m) = (None, None, None, None);
    for field in body.split(';') {
        let Some((k, v)) = field.split_once(':') else { continue };
        match k {
            "S" => s = Some(v),
            "P" => p = Some(v),
            "C" => c = Some(v),
            "M" => m = Some(v),
            _ => {}
        }
    }
    let id = s.filter(|v| !v.is_empty())?;
    let password = p?.to_string();
    let model = c.unwrap_or("").to_string();
    let ssid = if id.starts_with("DIRECT-") {
        id.to_string()
    } else if model.is_empty() {
        format!("DIRECT-{id}")
    } else {
        format!("DIRECT-{id}:{model}")
    };
    Some(CameraQr { ssid, password, model, mac: m.unwrap_or("").to_string() })
}

impl CameraQr {
    pub fn to_json(&self) -> String {
        serde_json::json!({
            "ssid": self.ssid,
            "password": self.password,
            "model": self.model,
            "mac": self.mac,
        })
        .to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_zv_e10_code() {
        let q = parse_camera_qr("W01:S:u6E1;P:abcd1234;C:ZV-E10;M:3490EAF14D71;").unwrap();
        assert_eq!(q.ssid, "DIRECT-u6E1:ZV-E10");
        assert_eq!(q.password, "abcd1234");
        assert_eq!(q.model, "ZV-E10");
        assert_eq!(q.mac, "3490EAF14D71");
    }

    #[test]
    fn rejects_other_codes() {
        assert!(parse_camera_qr("https://example.com").is_none());
        assert!(parse_camera_qr("WIFI:S:home;T:WPA;P:x;;").is_none());
        assert!(parse_camera_qr("W01:P:x;C:ZV-E10;").is_none());
    }

    #[test]
    fn keeps_full_ssid_when_given() {
        let q = parse_camera_qr("W01:S:DIRECT-ab12:ILCE-6400;P:pw;").unwrap();
        assert_eq!(q.ssid, "DIRECT-ab12:ILCE-6400");
    }
}
