//! TLS identities: one self-signed P-256 certificate per desktop library (and,
//! on the phone, one per device). Peers pin each other by certificate fingerprint.

use std::path::Path;

use sha2::{Digest, Sha256};

/// A certificate and its private key, both DER.
#[derive(Clone)]
pub struct Identity {
    /// Certificate DER.
    pub cert_der: Vec<u8>,
    /// PKCS#8 private key DER.
    pub key_der: Vec<u8>,
}

impl std::fmt::Debug for Identity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Identity")
            .field("fingerprint", &hex(&self.fingerprint()))
            .finish_non_exhaustive()
    }
}

/// Identity creation or storage failed.
#[derive(Debug, thiserror::Error)]
pub enum IdentityError {
    /// Certificate generation failed.
    #[error("could not generate a certificate: {0}")]
    Generate(#[from] rcgen::Error),
    /// Reading or writing the identity files failed.
    #[error("identity storage: {0}")]
    Io(#[from] std::io::Error),
}

const CERT_FILE: &str = "sync-identity-cert.der";
const KEY_FILE: &str = "sync-identity-key.der";

impl Identity {
    /// Generates a new self-signed P-256 identity.
    ///
    /// # Errors
    ///
    /// [`IdentityError::Generate`] if key or certificate generation fails.
    pub fn generate(common_name: &str) -> Result<Self, IdentityError> {
        let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256)?;
        let mut params = rcgen::CertificateParams::new(vec!["mytunes.local".to_owned()])?;
        params
            .distinguished_name
            .push(rcgen::DnType::CommonName, common_name);
        // Peers pin the exact certificate, so validity dates carry no trust; keep them wide.
        params.not_before = rcgen::date_time_ymd(2025, 1, 1);
        params.not_after = rcgen::date_time_ymd(2075, 1, 1);
        let cert = params.self_signed(&key)?;
        Ok(Self {
            cert_der: cert.der().to_vec(),
            key_der: key.serialize_der(),
        })
    }

    /// Loads the identity stored in `dir`, creating and saving one if absent.
    /// The key file is written with owner-only permissions on Unix.
    ///
    /// # Errors
    ///
    /// [`IdentityError`] if the files can't be read, written or generated.
    pub fn load_or_create(dir: &Path, common_name: &str) -> Result<Self, IdentityError> {
        let cert_path = dir.join(CERT_FILE);
        let key_path = dir.join(KEY_FILE);
        if cert_path.exists() && key_path.exists() {
            return Ok(Self {
                cert_der: std::fs::read(cert_path)?,
                key_der: std::fs::read(key_path)?,
            });
        }
        std::fs::create_dir_all(dir)?;
        let identity = Self::generate(common_name)?;
        write_private(&key_path, &identity.key_der)?;
        std::fs::write(&cert_path, &identity.cert_der)?;
        Ok(identity)
    }

    /// SHA-256 of the certificate DER.
    pub fn fingerprint(&self) -> [u8; 32] {
        fingerprint(&self.cert_der)
    }
}

#[cfg(unix)]
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

#[cfg(not(unix))]
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    std::fs::write(path, bytes)
}

/// SHA-256 of a certificate DER.
pub fn fingerprint(cert_der: &[u8]) -> [u8; 32] {
    Sha256::digest(cert_der).into()
}

/// Lowercase hex.
pub fn hex(bytes: &[u8]) -> String {
    data_encoding::HEXLOWER.encode(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identities_persist_and_differ() {
        let dir = tempfile::tempdir().unwrap();
        let first = Identity::load_or_create(dir.path(), "MyTunes test").unwrap();
        let again = Identity::load_or_create(dir.path(), "MyTunes test").unwrap();
        assert_eq!(first.fingerprint(), again.fingerprint());
        assert_ne!(
            first.fingerprint(),
            Identity::generate("other").unwrap().fingerprint()
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.path().join(KEY_FILE))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o077, 0);
        }
    }
}
