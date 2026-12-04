//! This device's key and certificate, and the devices it is linked with.

use std::fs;
use std::io;
use std::path::Path;

use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const CERT_FILE: &str = "device-cert.der";
const KEY_FILE: &str = "device-key.der";
const STORE_FILE: &str = "devices.json";

/// This device's TLS identity. The certificate is self-signed; other devices
/// pin its id when they link.
pub struct Identity {
    pub id: String,
    pub cert: CertificateDer<'static>,
    pub key: PrivateKeyDer<'static>,
}

impl Clone for Identity {
    fn clone(&self) -> Self {
        Identity {
            id: self.id.clone(),
            cert: self.cert.clone(),
            key: self.key.clone_key(),
        }
    }
}

/// A device's id: the SHA-256 of its certificate, in hex.
pub fn device_id(cert_der: &[u8]) -> String {
    hex::encode(Sha256::digest(cert_der))
}

/// Loads this device's identity from `dir`, or makes one on first use.
pub fn load_or_create(dir: &Path) -> io::Result<Identity> {
    let cert_path = dir.join(CERT_FILE);
    let key_path = dir.join(KEY_FILE);

    let (cert, key) = match (fs::read(&cert_path), fs::read(&key_path)) {
        (Ok(cert), Ok(key)) => (cert, key),
        _ => {
            let made = rcgen::generate_simple_self_signed(vec!["linklane".to_string()])
                .map_err(io::Error::other)?;
            let cert = made.cert.der().to_vec();
            let key = made.key_pair.serialize_der();
            fs::create_dir_all(dir)?;
            write_private(&key_path, &key)?;
            fs::write(&cert_path, &cert)?;
            (cert, key)
        }
    };

    Ok(Identity {
        id: device_id(&cert),
        cert: CertificateDer::from(cert),
        key: PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key)),
    })
}

fn write_private(path: &Path, data: &[u8]) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)?;
        file.write_all(data)
    }
    #[cfg(not(unix))]
    {
        fs::write(path, data)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LinkedDevice {
    pub id: String,
    pub name: String,
}

/// What `devices.json` holds.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Store {
    /// This device's name as others see it. `None`: the computer name.
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub linked: Vec<LinkedDevice>,
    /// Port to listen on. `None`: the default.
    #[serde(default)]
    pub port: Option<u16>,
}

impl Store {
    pub fn load(dir: &Path) -> Store {
        fs::read_to_string(dir.join(STORE_FILE))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, dir: &Path) {
        if let Ok(json) = serde_json::to_string_pretty(self) {
            fs::create_dir_all(dir).ok();
            fs::write(dir.join(STORE_FILE), json).ok();
        }
    }

    pub fn is_linked(&self, id: &str) -> bool {
        self.linked.iter().any(|d| d.id == id)
    }

    /// Adds or renames a linked device.
    pub fn link(&mut self, id: &str, name: &str) {
        match self.linked.iter_mut().find(|d| d.id == id) {
            Some(device) => device.name = name.to_string(),
            None => self.linked.push(LinkedDevice {
                id: id.to_string(),
                name: name.to_string(),
            }),
        }
    }

    pub fn unlink(&mut self, id: &str) {
        self.linked.retain(|d| d.id != id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("linklane-test-{}-{}", name, std::process::id()));
        fs::remove_dir_all(&dir).ok();
        dir
    }

    #[test]
    fn keeps_the_same_identity_across_starts() {
        let dir = temp_dir("identity");
        let first = load_or_create(&dir).unwrap();
        let second = load_or_create(&dir).unwrap();
        assert_eq!(first.id, second.id);
        assert_eq!(first.id.len(), 64);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn links_renames_and_unlinks() {
        let mut store = Store::default();
        store.link("a", "Mac");
        store.link("a", "MacBook");
        assert_eq!(store.linked.len(), 1);
        assert_eq!(store.linked[0].name, "MacBook");
        assert!(store.is_linked("a"));
        store.unlink("a");
        assert!(!store.is_linked("a"));
    }
}
