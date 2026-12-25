//! Derives fetch-photos' APK signing key and certificate from one 32-byte
//! seed. The same seed always gives the same EC P-256 key and a byte-identical
//! self-signed certificate, so Android installs every release over the last.
//!
//! Run it as `FETCH_PHOTOS_SIGNING_SEED=... signing-key KEY.pem CERT.pem`, and
//! make a seed with `openssl rand -base64 32`.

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

/// The certificate is valid from 2026-01-01 to 2126-01-01. Fixed dates, names
/// and serial keep it byte-identical, since RFC 6979 makes ECDSA deterministic.
const NOT_BEFORE: Duration = Duration::from_secs(1_767_225_600);
const NOT_AFTER: Duration = Duration::from_secs(4_922_899_200);

/// The secret behind the signing key, exactly 32 bytes given as standard
/// base64.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct SigningSeed([u8; SigningSeed::LEN]);

impl SigningSeed {
    pub const LEN: usize = 32;
    /// Length of the base64 text for 32 bytes, padding included.
    pub const BASE64_LEN: usize = 44;

    /// Derives HKDF-SHA256 output for one purpose.
    fn derive<const N: usize>(self, info: &str) -> [u8; N] {
        let mut out = [0u8; N];
        Hkdf::<Sha256>::new(Some(b"fetch-photos signing v2"), &self.0)
            .expand(info.as_bytes(), &mut out)
            .expect("the HKDF output length must be valid");
        out
    }

    pub fn signing_key(self) -> SigningKey {
        // A derived value fails to be a P-256 scalar only with negligible
        // chance, and then the next counter is tried.
        (0u32..)
            .find_map(|i| {
                SigningKey::from_bytes(&self.derive::<32>(&format!("key {i}")).into()).ok()
            })
            .expect("some counter must give a valid P-256 key")
    }

    pub fn serial(self) -> [u8; 16] {
        let mut s = self.derive::<16>("serial");
        // The serial must be positive and use all 16 bytes.
        s[0] &= 0x7F;
        s[0] |= 0x40;
        s
    }
}

// The seed is never printed.
impl fmt::Debug for SigningSeed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SigningSeed(..)")
    }
}

impl FromStr for SigningSeed {
    type Err = SeedError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let s = s.trim();
        if s.len() != Self::BASE64_LEN {
            return Err(SeedError::WrongTextLength(s.len()));
        }
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(s)
            .map_err(|_| SeedError::NotBase64)?;
        let bytes: [u8; Self::LEN] = bytes
            .try_into()
            .map_err(|b: Vec<u8>| SeedError::WrongByteLength(b.len()))?;
        Ok(SigningSeed(bytes))
    }
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum SeedError {
    #[error(
        "FETCH_PHOTOS_SIGNING_SEED must be {len} base64 characters for 32 bytes, got {0}; \
         make one with `openssl rand -base64 32`",
        len = SigningSeed::BASE64_LEN
    )]
    WrongTextLength(usize),
    #[error("FETCH_PHOTOS_SIGNING_SEED is not valid base64")]
    NotBase64,
    #[error("FETCH_PHOTOS_SIGNING_SEED must decode to 32 bytes, got {0}")]
    WrongByteLength(usize),
}

#[derive(Debug, thiserror::Error)]
pub enum KeyError {
    #[error("cannot encode the key: {0}")]
    Key(#[from] p256::pkcs8::Error),
    #[error("cannot encode the certificate: {0}")]
    Der(#[from] der::Error),
    #[error("cannot read the public key: {0}")]
    PublicKey(#[from] x509_cert::spki::Error),
    #[error("cannot build the certificate: {0}")]
    Builder(#[from] x509_cert::builder::Error),
}

/// Returns the key as PKCS#8 PEM and the self-signed certificate as PEM.
pub fn key_and_certificate(seed: SigningSeed) -> Result<(String, String), KeyError> {
    let key = seed.signing_key();
    let key_pem = key.to_pkcs8_pem(LineEnding::LF)?.to_string();
    let subject = Name::from_str("CN=Fetch Photos")?;
    let validity = Validity {
        not_before: Time::GeneralTime(GeneralizedTime::from_unix_duration(NOT_BEFORE)?),
        not_after: Time::GeneralTime(GeneralizedTime::from_unix_duration(NOT_AFTER)?),
    };
    let spki = SubjectPublicKeyInfoOwned::from_key(*key.verifying_key())?;
    let serial = SerialNumber::new(&seed.serial())?;
    let cert = CertificateBuilder::new(Profile::Root, serial, validity, subject, spki, &key)?
        .build::<DerSignature>()?;
    Ok((key_pem, cert.to_pem(LineEnding::LF)?))
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 3 {
        eprintln!("usage: FETCH_PHOTOS_SIGNING_SEED=... signing-key KEY.pem CERT.pem");
        return ExitCode::from(2);
    }
    let seed: SigningSeed = match std::env::var("FETCH_PHOTOS_SIGNING_SEED")
        .unwrap_or_default()
        .parse()
    {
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
    if let Err(e) =
        std::fs::write(&args[1], key_pem).and_then(|_| std::fs::write(&args[2], &cert_pem))
    {
        eprintln!("error: {e}");
        return ExitCode::FAILURE;
    }
    let b64: String = cert_pem
        .lines()
        .filter(|l| !l.starts_with("-----"))
        .collect();
    let der = base64::engine::general_purpose::STANDARD
        .decode(b64)
        .expect("a PEM this tool wrote must hold valid base64");
    let fp: String = Sha256::digest(der)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    println!("certificate SHA-256: {fp}");
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEED: &str = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=";

    #[test]
    fn certificate_reproduced_from_same_seed() {
        let seed: SigningSeed = SEED.parse().unwrap();
        // The seed is `Copy`, so it is still usable after this.
        let copy = seed;
        assert_eq!(
            key_and_certificate(seed).unwrap(),
            key_and_certificate(copy).unwrap()
        );
    }

    #[test]
    fn seed_rejected_unless_base64_of_32_bytes() {
        assert_eq!(
            "abc".parse::<SigningSeed>(),
            Err(SeedError::WrongTextLength(3))
        );
        // 33 bytes take 44 characters with no padding and must still be refused.
        let longer = base64::engine::general_purpose::STANDARD.encode([7u8; 33]);
        assert!(longer.parse::<SigningSeed>().is_err());
        assert_eq!(
            "!".repeat(44).parse::<SigningSeed>(),
            Err(SeedError::NotBase64)
        );
    }

    #[test]
    fn seed_hidden_from_debug_output() {
        assert_eq!(
            format!("{:?}", SEED.parse::<SigningSeed>().unwrap()),
            "SigningSeed(..)"
        );
    }

    #[test]
    fn certificate_changed_by_another_seed() {
        let other = base64::engine::general_purpose::STANDARD.encode([9u8; 32]);
        assert_ne!(
            key_and_certificate(SEED.parse().unwrap()).unwrap().1,
            key_and_certificate(other.parse().unwrap()).unwrap().1
        );
    }
}
