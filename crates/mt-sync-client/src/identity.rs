//! The phone's TLS identity: a self-signed P-256 certificate created at pairing.
//! The desktop pins its SHA-256 fingerprint.

use sha2::{Digest, Sha256};

/// A certificate and PKCS#8 private key, both DER.
#[derive(Clone)]
pub struct ClientIdentity {
    /// Certificate DER.
    pub cert_der: Vec<u8>,
    /// PKCS#8 private key DER. Keep it in the Keychain or Android Keystore.
    pub key_der: Vec<u8>,
}

impl std::fmt::Debug for ClientIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClientIdentity")
            .field(
                "fingerprint",
                &data_encoding::HEXLOWER.encode(&self.fingerprint()),
            )
            .finish_non_exhaustive()
    }
}

impl ClientIdentity {
    /// Generates a new identity named after the phone.
    ///
    /// # Errors
    ///
    /// An rcgen error if generation fails.
    pub fn generate(device_name: &str) -> Result<Self, rcgen::Error> {
        let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256)?;
        let mut params = rcgen::CertificateParams::new(Vec::<String>::new())?;
        params
            .distinguished_name
            .push(rcgen::DnType::CommonName, device_name);
        params.not_before = rcgen::date_time_ymd(2025, 1, 1);
        params.not_after = rcgen::date_time_ymd(2075, 1, 1);
        let cert = params.self_signed(&key)?;
        Ok(Self {
            cert_der: cert.der().to_vec(),
            key_der: key.serialize_der(),
        })
    }

    /// SHA-256 of the certificate DER.
    pub fn fingerprint(&self) -> [u8; 32] {
        Sha256::digest(&self.cert_der).into()
    }
}

/// Parses a 64-character hex fingerprint (as carried in the pairing QR code).
pub fn parse_fingerprint(hex: &str) -> Option<[u8; 32]> {
    let bytes = data_encoding::HEXLOWER_PERMISSIVE
        .decode(hex.as_bytes())
        .ok()?;
    bytes.try_into().ok()
}
