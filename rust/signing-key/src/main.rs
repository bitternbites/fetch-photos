//! Derives fetch-photos' APK signing key and certificate from one 32-byte seed.
//!
//! The same seed always gives the same EC P-256 key and a byte-identical self-signed
//! certificate (fixed names, dates and serial; ECDSA signatures are deterministic per
//! RFC 6979), so every release is signed alike and Android installs it over the last.
//!
//! Usage: FETCH_PHOTOS_SIGNING_SEED=<base64 of 32 bytes> signing-key KEY.pem CERT.pem
//! Make a seed with: openssl rand -base64 32

use base64::Engine;
use der::{asn1::GeneralizedTime, EncodePem};
use hkdf::Hkdf;
use p256::{
    ecdsa::{DerSignature, SigningKey},
    pkcs8::{EncodePrivateKey, LineEnding},
};
use sha2::{Digest, Sha256};
use std::{fmt, process::ExitCode, str::FromStr, time::Duration};
use x509_cert::{
    builder::{Builder, CertificateBuilder, Profile},
    name::Name,
    serial_number::SerialNumber,
    spki::SubjectPublicKeyInfoOwned,
    time::{Time, Validity},
};

/// The secret behind the signing key: exactly 32 bytes, given as standard base64.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct SigningSeed([u8; SigningSeed::LEN]);

impl SigningSeed {
    pub const LEN: usize = 32;
    /// Length of the base64 text for 32 bytes, padding included.
    pub const BASE64_LEN: usize = 44;

    /// HKDF-SHA256 output for one purpose.
    fn derive<const N: usize>(self, info: &str) -> [u8; N] {
        let mut out = [0u8; N];
        Hkdf::<Sha256>::new(Some(b"fetch-photos signing v2"), &self.0)
            .expand(info.as_bytes(), &mut out)
            .expect("HKDF output length is valid");
        out
    }

    pub fn signing_key(self) -> SigningKey {
        // A derived value is a valid P-256 scalar except with negligible chance; try the
        // next counter if not.
        (0u32..)
            .find_map(|i| SigningKey::from_bytes(&self.derive::<32>(&format!("key {i}")).into()).ok())
            .expect("a valid key")
    }

    pub fn serial(self) -> [u8; 16] {
        let mut s = self.derive::<16>("serial");
        s[0] &= 0x7F; // positive
        s[0] |= 0x40; // and of full length
        s
    }
}

// Never print the seed.
impl fmt::Debug for SigningSeed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SigningSeed(..)")
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum SeedError {
    WrongTextLength(usize),
    NotBase64,
    WrongByteLength(usize),
}

impl fmt::Display for SeedError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SeedError::WrongTextLength(n) => write!(
                f,
                "FETCH_PHOTOS_SIGNING_SEED must be {} base64 characters (32 bytes), got {n}; make one with `openssl rand -base64 32`",
                SigningSeed::BASE64_LEN
            ),
            SeedError::NotBase64 => f.write_str("FETCH_PHOTOS_SIGNING_SEED is not valid base64"),
            SeedError::WrongByteLength(n) => write!(f, "FETCH_PHOTOS_SIGNING_SEED must decode to 32 bytes, got {n}"),
        }
    }
}

impl FromStr for SigningSeed {
    type Err = SeedError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let s = s.trim();
        if s.len() != Self::BASE64_LEN {
            return Err(SeedError::WrongTextLength(s.len()));
        }
        let bytes = base64::engine::general_purpose::STANDARD.decode(s).map_err(|_| SeedError::NotBase64)?;
        let bytes: [u8; Self::LEN] = bytes.try_into().map_err(|b: Vec<u8>| SeedError::WrongByteLength(b.len()))?;
        Ok(SigningSeed(bytes))
    }
}

/// The key as PKCS#8 PEM and the self-signed certificate as PEM.
pub fn key_and_certificate(seed: SigningSeed) -> Result<(String, String), Box<dyn std::error::Error>> {
    let key = seed.signing_key();
    let key_pem = key.to_pkcs8_pem(LineEnding::LF)?.to_string();
    let subject = Name::from_str("CN=Fetch Photos")?;
    let validity = Validity {
        // 2026-01-01 to 2126-01-01, fixed so the certificate never changes.
        not_before: Time::GeneralTime(GeneralizedTime::from_unix_duration(Duration::from_secs(1_767_225_600))?),
        not_after: Time::GeneralTime(GeneralizedTime::from_unix_duration(Duration::from_secs(4_922_899_200))?),
    };
    let spki = SubjectPublicKeyInfoOwned::from_key(*key.verifying_key())?;
    let serial = SerialNumber::new(&seed.serial())?;
    let cert = CertificateBuilder::new(Profile::Root, serial, validity, subject, spki, &key)?.build::<DerSignature>()?;
    Ok((key_pem, cert.to_pem(LineEnding::LF)?))
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 3 {
        eprintln!("usage: FETCH_PHOTOS_SIGNING_SEED=... signing-key KEY.pem CERT.pem");
        return ExitCode::from(2);
    }
    let seed: SigningSeed = match std::env::var("FETCH_PHOTOS_SIGNING_SEED").unwrap_or_default().parse() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };
    let (key_pem, cert_pem) = match key_and_certificate(seed) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };
    let der = pem_body(&cert_pem);
    if let Err(e) = std::fs::write(&args[1], key_pem).and_then(|_| std::fs::write(&args[2], &cert_pem)) {
        eprintln!("error: {e}");
        return ExitCode::FAILURE;
    }
    let fp: String = Sha256::digest(der).iter().map(|b| format!("{b:02x}")).collect();
    println!("certificate SHA-256: {fp}");
    ExitCode::SUCCESS
}

fn pem_body(pem: &str) -> Vec<u8> {
    let b64: String = pem.lines().filter(|l| !l.starts_with("-----")).collect();
    base64::engine::general_purpose::STANDARD.decode(b64).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEED: &str = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=";

    #[test]
    fn same_seed_same_certificate() {
        let seed: SigningSeed = SEED.parse().unwrap();
        let copy = seed; // Copy: still usable below
        assert_eq!(key_and_certificate(seed).unwrap(), key_and_certificate(copy).unwrap());
    }

    #[test]
    fn rejects_wrong_lengths() {
        assert_eq!("abc".parse::<SigningSeed>(), Err(SeedError::WrongTextLength(3)));
        // 33 bytes is 44 characters with no padding... and must still be refused.
        let longer = base64::engine::general_purpose::STANDARD.encode([7u8; 33]);
        assert!(longer.parse::<SigningSeed>().is_err());
        assert_eq!("!".repeat(44).parse::<SigningSeed>(), Err(SeedError::NotBase64));
        assert!(format!("{:?}", SEED.parse::<SigningSeed>().unwrap()).contains(".."));
    }

    #[test]
    fn different_seeds_differ() {
        let other = base64::engine::general_purpose::STANDARD.encode([9u8; 32]);
        assert_ne!(
            key_and_certificate(SEED.parse().unwrap()).unwrap().1,
            key_and_certificate(other.parse().unwrap()).unwrap().1
        );
    }
}
