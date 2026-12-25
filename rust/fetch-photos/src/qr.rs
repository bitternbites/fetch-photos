//! Parses the Wi-Fi QR code that Sony cameras show for Imaging Edge Mobile.
//! A ZV-E10 shows `W01:S:<id>;P:<password>;C:<model>;M:<mac>;`, and its
//! network is then named like `DIRECT-u6E1:ZV-E10`.

use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CameraQr {
    pub ssid: String,
    pub password: String,
    pub model: String,
    pub mac: String,
}

impl CameraQr {
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("a camera QR must be serializable")
    }
}

pub fn parse_camera_qr(text: &str) -> Option<CameraQr> {
    let body = text.trim().strip_prefix("W01:")?;
    let (mut s, mut p, mut c, mut m) = (None, None, None, None);
    for field in body.split(';') {
        let Some((k, v)) = field.split_once(':') else {
            continue;
        };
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
    Some(CameraQr {
        ssid,
        password,
        model,
        mac: m.unwrap_or("").to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn camera_qr_parsed_from_zv_e10_code() {
        let q = parse_camera_qr("W01:S:u6E1;P:abcd1234;C:ZV-E10;M:3490EAF14D71;").unwrap();
        assert_eq!(q.ssid, "DIRECT-u6E1:ZV-E10");
        assert_eq!(q.password, "abcd1234");
        assert_eq!(q.model, "ZV-E10");
        assert_eq!(q.mac, "3490EAF14D71");
    }

    #[test]
    fn camera_qr_rejected_for_other_codes() {
        assert!(parse_camera_qr("https://example.com").is_none());
        assert!(parse_camera_qr("WIFI:S:home;T:WPA;P:x;;").is_none());
        assert!(parse_camera_qr("W01:P:x;C:ZV-E10;").is_none());
    }

    #[test]
    fn camera_qr_ssid_kept_when_given_in_full() {
        let q = parse_camera_qr("W01:S:DIRECT-ab12:ILCE-6400;P:pw;").unwrap();
        assert_eq!(q.ssid, "DIRECT-ab12:ILCE-6400");
    }
}
