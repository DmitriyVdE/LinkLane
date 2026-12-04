//! This device's key and certificate, and the devices it is linked with.

use std::fs;
use std::io;
use std::path::Path;

use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const CERT_FILE: &str = "device-cert.der";
const KEY_FILE: &str = "device-key.der";
pub(super) const STORE_FILE: &str = "devices.json";
/// A hash of the computer's id (`platform::machine_id`), to notice when the
/// files were copied to another computer.
const MACHINE_FILE: &str = "device-machine";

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

/// Where this device's identity and links are kept: on Windows in the
/// local (not roaming) app data, so a roaming profile doesn't take them to
/// another computer; on macOS in Application Support. Either way the files
/// are tied to the computer (`MACHINE_FILE`).
pub fn default_dir() -> std::path::PathBuf {
    #[cfg(windows)]
    let base = dirs::data_local_dir();
    #[cfg(not(windows))]
    let base = dirs::config_dir();
    base.unwrap_or_else(|| ".".into()).join("com.eliostruyf.linklane")
}

/// Loads this device's identity from `dir`, or makes one on first use.
pub fn load_or_create(dir: &Path) -> io::Result<Identity> {
    load_or_create_on(dir, crate::platform::machine_id().as_deref())
}

/// `load_or_create` on the computer with the id `machine`. A key or
/// certificate that is missing, damaged or doesn't fit the other one is
/// moved aside (`*.bad`) and a new identity is made: linked devices then have
/// to link again, but the feature keeps working. Files that came from
/// another computer (Migration Assistant, a copied profile) are moved aside
/// too, so two computers never share one identity. A file that is there but
/// can't be read (no permission, or another program holds it) is an error
/// instead: replacing it would unlink every device for a passing problem.
pub fn load_or_create_on(dir: &Path, machine: Option<&str>) -> io::Result<Identity> {
    let cert_path = dir.join(CERT_FILE);
    let key_path = dir.join(KEY_FILE);
    let machine_path = dir.join(MACHINE_FILE);
    let machine = machine.map(|m| hex::encode(Sha256::digest(m.as_bytes())));
    // Only a valid hash counts. A damaged one (empty after a crash, say)
    // says nothing about where the files come from: it counts as not
    // recorded and is written again.
    let recorded = read_if_there(&machine_path)?
        .map(|b| String::from_utf8_lossy(&b).trim().to_string())
        .filter(|hash| hash.len() == 64 && hash.bytes().all(|c| c.is_ascii_hexdigit()));
    let moved = match (&machine, &recorded) {
        (Some(now), Some(then)) => !now.eq_ignore_ascii_case(then),
        _ => false,
    };

    if moved {
        log::warn!("devices: these files come from another computer, making a new identity");
        for path in [&cert_path, &key_path, &dir.join(STORE_FILE)] {
            if path.exists() {
                move_aside_as(path, "from-another-computer");
            }
        }
    } else if let (Some(cert), Some(key)) = (read_if_there(&cert_path)?, read_if_there(&key_path)?) {
        let identity = Identity::from_der(cert, key);
        if super::wire::server_config(&identity).is_ok() {
            if let (Some(machine), None) = (&machine, &recorded) {
                write_atomic(&machine_path, machine.as_bytes())?;
            }
            return Ok(identity);
        }
        log::warn!("devices: this device's key or certificate is damaged, making a new one");
    }
    for path in [&cert_path, &key_path] {
        if path.exists() {
            move_aside(path);
        }
    }

    let made = rcgen::generate_simple_self_signed(vec!["linklane".to_string()]).map_err(io::Error::other)?;
    let cert = made.cert.der().to_vec();
    let key = made.key_pair.serialize_der();
    fs::create_dir_all(dir)?;
    write_private(&key_path, &key)?;
    write_atomic(&cert_path, &cert)?;
    if let Some(machine) = &machine {
        write_atomic(&machine_path, machine.as_bytes())?;
    }
    Ok(Identity::from_der(cert, key))
}

impl Identity {
    pub(super) fn from_der(cert: Vec<u8>, key: Vec<u8>) -> Identity {
        Identity {
            id: device_id(&cert),
            cert: CertificateDer::from(cert),
            key: PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key)),
        }
    }
}

/// A file that is there but couldn't be read.
#[derive(Debug)]
pub struct Unreadable {
    pub path: std::path::PathBuf,
    pub error: io::Error,
}

impl std::fmt::Display for Unreadable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "couldn't read {}: {}", self.path.display(), self.error)
    }
}

impl std::error::Error for Unreadable {}

/// Reads a file; `None` if it isn't there. A read that fails is tried a few
/// more times (another program, such as a virus scanner, may hold the file
/// for a moment) and then is an error that names the file.
fn read_if_there(path: &Path) -> io::Result<Option<Vec<u8>>> {
    let mut tries = 0;
    loop {
        match fs::read(path) {
            Ok(data) => return Ok(Some(data)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(_) if tries < 3 => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            Err(e) => {
                log::warn!("devices: can't read {}: {e}", path.display());
                return Err(io::Error::new(e.kind(), Unreadable { path: path.to_path_buf(), error: e }));
            }
        }
    }
}

/// Renames `path` to `path.bad` (replacing an older one), so a damaged file
/// is kept for a look but no longer used.
fn move_aside(path: &Path) {
    move_aside_as(path, "bad");
}

fn move_aside_as(path: &Path, suffix: &str) {
    let mut bad = path.as_os_str().to_owned();
    bad.push(".");
    bad.push(suffix);
    if let Err(e) = fs::rename(path, &bad) {
        log::warn!("devices: couldn't move {} aside: {e}", path.display());
    }
}

/// Writes `data` to a temporary file next to `path` and renames it over
/// `path`, so a crash or full disk never leaves half a file.
fn write_atomic(path: &Path, data: &[u8]) -> io::Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = std::path::PathBuf::from(tmp);
    {
        use std::io::Write;
        let mut file = fs::File::create(&tmp)?;
        file.write_all(data)?;
        file.sync_all()?;
    }
    fs::rename(&tmp, path).inspect_err(|_| {
        fs::remove_file(&tmp).ok();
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
        write_atomic(path, data)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LinkedDevice {
    pub id: String,
    pub name: String,
}

/// A device unlinked here that couldn't be told yet (it was offline). It is
/// told when it shows up again, for at most `UNLINK_PENDING_DAYS`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PendingUnlink {
    pub id: String,
    /// When it was unlinked, in seconds since 1970.
    pub since: u64,
}

pub const UNLINK_PENDING_DAYS: u64 = 30;

/// Now, in seconds since 1970.
pub fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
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
    /// Unlinked devices still to be told.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unlinking: Vec<PendingUnlink>,
}

impl Store {
    /// Reads `devices.json`. A file that is damaged (not text, or not the
    /// expected JSON) is moved aside (`devices.json.bad`) rather than
    /// silently replaced by the next save. One that can't be read at all is
    /// an error, so nothing saves over it.
    pub fn load(dir: &Path) -> io::Result<Store> {
        let path = dir.join(STORE_FILE);
        let Some(data) = read_if_there(&path)? else {
            return Ok(Store::default());
        };
        let parsed = std::str::from_utf8(&data)
            .map_err(|e| e.to_string())
            .and_then(|text| serde_json::from_str(text).map_err(|e| e.to_string()));
        match parsed {
            Ok(store) => Ok(store),
            Err(e) => {
                log::warn!("devices: {} is damaged ({e}), starting with no linked devices", path.display());
                move_aside(&path);
                Ok(Store::default())
            }
        }
    }

    pub fn save(&self, dir: &Path) -> io::Result<()> {
        let json = serde_json::to_string_pretty(self).map_err(io::Error::other)?;
        fs::create_dir_all(dir)?;
        write_atomic(&dir.join(STORE_FILE), json.as_bytes())
    }

    pub fn is_linked(&self, id: &str) -> bool {
        self.linked.iter().any(|d| d.id == id)
    }

    /// Adds or renames a linked device.
    pub fn link(&mut self, id: &str, name: &str) {
        self.unlinking.retain(|p| p.id != id);
        match self.linked.iter_mut().find(|d| d.id == id) {
            Some(device) => device.name = name.to_string(),
            None => self.linked.push(LinkedDevice {
                id: id.to_string(),
                name: name.to_string(),
            }),
        }
    }

    /// Forgets a device, also an unlink still to be told.
    pub fn unlink(&mut self, id: &str) {
        self.linked.retain(|d| d.id != id);
        self.unlinking.retain(|p| p.id != id);
    }

    /// Unlinks a device and remembers to tell it (`PendingUnlink`).
    pub fn unlink_and_tell(&mut self, id: &str, now: u64) {
        let was_linked = self.is_linked(id);
        self.unlink(id);
        if was_linked {
            self.unlinking.push(PendingUnlink { id: id.to_string(), since: now });
        }
    }

    /// Whether the device `id` still has to be told that it was unlinked.
    pub fn is_unlinking(&self, id: &str, now: u64) -> bool {
        self.unlinking.iter().any(|p| p.id == id && !p.expired(now))
    }

    /// Whether any unlink is still to be told.
    pub fn has_unlinking(&self, now: u64) -> bool {
        self.unlinking.iter().any(|p| !p.expired(now))
    }

    /// Drops unlinks that were told, or that waited too long. Returns
    /// whether one was dropped.
    pub fn drop_unlinking(&mut self, now: u64, told: Option<&str>) -> bool {
        let before = self.unlinking.len();
        self.unlinking.retain(|p| Some(p.id.as_str()) != told && !p.expired(now));
        self.unlinking.len() != before
    }
}

impl PendingUnlink {
    fn expired(&self, now: u64) -> bool {
        now.saturating_sub(self.since) > UNLINK_PENDING_DAYS * 24 * 60 * 60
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
    fn makes_a_new_identity_when_the_key_is_damaged() {
        let dir = temp_dir("damaged-key");
        let first = load_or_create(&dir).unwrap();
        fs::write(dir.join(KEY_FILE), b"not a key").unwrap();
        let second = load_or_create(&dir).unwrap();
        assert_ne!(first.id, second.id);
        assert!(dir.join("device-key.der.bad").exists());
        // The new one is kept.
        assert_eq!(load_or_create(&dir).unwrap().id, second.id);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn makes_a_new_identity_when_key_and_certificate_dont_match() {
        let (a, b) = (temp_dir("mismatch-a"), temp_dir("mismatch-b"));
        let first = load_or_create(&a).unwrap();
        load_or_create(&b).unwrap();
        fs::copy(b.join(KEY_FILE), a.join(KEY_FILE)).unwrap();
        assert_ne!(load_or_create(&a).unwrap().id, first.id);
        fs::remove_dir_all(&a).ok();
        fs::remove_dir_all(&b).ok();
    }

    #[test]
    fn makes_a_new_identity_on_another_computer() {
        let dir = temp_dir("moved");
        let first = load_or_create_on(&dir, Some("mac-1")).unwrap();
        let mut store = Store::default();
        store.link("a", "PC");
        store.save(&dir).unwrap();
        assert_eq!(load_or_create_on(&dir, Some("mac-1")).unwrap().id, first.id);

        // Migrated to another Mac: a new identity, and its links were the
        // old computer's.
        let second = load_or_create_on(&dir, Some("mac-2")).unwrap();
        assert_ne!(second.id, first.id);
        assert!(Store::load(&dir).unwrap().linked.is_empty());
        assert!(dir.join("devices.json.from-another-computer").exists());
        assert_eq!(load_or_create_on(&dir, Some("mac-2")).unwrap().id, second.id);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn rewrites_a_damaged_computer_id() {
        let dir = temp_dir("damaged-machine");
        let first = load_or_create_on(&dir, Some("mac-1")).unwrap();
        let mut store = Store::default();
        store.link("a", "PC");
        store.save(&dir).unwrap();
        for damaged in [&b""[..], b"\xff\xfe", b"not a hash", &[b'a'; 63][..]] {
            fs::write(dir.join(MACHINE_FILE), damaged).unwrap();
            // Same identity and links, and the id is written again.
            assert_eq!(load_or_create_on(&dir, Some("mac-1")).unwrap().id, first.id);
            assert_eq!(Store::load(&dir).unwrap().linked.len(), 1);
            assert_eq!(fs::read_to_string(dir.join(MACHINE_FILE)).unwrap().len(), 64);
        }
        // A valid hash of another computer still counts.
        assert_ne!(load_or_create_on(&dir, Some("mac-2")).unwrap().id, first.id);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn saves_and_loads_the_store() {
        let dir = temp_dir("store");
        let mut store = Store::default();
        store.link("a", "Mac");
        store.save(&dir).unwrap();
        assert_eq!(Store::load(&dir).unwrap().linked, store.linked);
        assert!(!dir.join("devices.json.tmp").exists());
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn keeps_a_damaged_store_aside() {
        let dir = temp_dir("damaged-store");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(STORE_FILE), "{ not json").unwrap();
        assert!(Store::load(&dir).unwrap().linked.is_empty());
        assert_eq!(fs::read_to_string(dir.join("devices.json.bad")).unwrap(), "{ not json");
        assert!(!dir.join(STORE_FILE).exists());

        // Not even text.
        fs::write(dir.join(STORE_FILE), [0xff, 0xfe, 0x00, 0x7b]).unwrap();
        assert!(Store::load(&dir).unwrap().linked.is_empty());
        assert_eq!(fs::read(dir.join("devices.json.bad")).unwrap(), [0xff, 0xfe, 0x00, 0x7b]);
        assert!(!dir.join(STORE_FILE).exists());
        fs::remove_dir_all(&dir).ok();
    }

    /// A file that is there but can't be read (here a folder in its place)
    /// is an error, and nothing is moved aside or replaced.
    #[test]
    fn leaves_unreadable_files_alone() {
        let dir = temp_dir("unreadable-store");
        fs::create_dir_all(dir.join(STORE_FILE)).unwrap();
        assert!(Store::load(&dir).is_err());
        assert!(dir.join(STORE_FILE).is_dir());
        fs::remove_dir_all(&dir).ok();

        let dir = temp_dir("unreadable-key");
        let first = load_or_create(&dir).unwrap();
        let key = fs::read(dir.join(KEY_FILE)).unwrap();
        fs::remove_file(dir.join(KEY_FILE)).unwrap();
        fs::create_dir_all(dir.join(KEY_FILE)).unwrap();
        assert!(load_or_create(&dir).is_err());
        assert!(dir.join(KEY_FILE).is_dir());
        assert!(!dir.join("device-cert.der.bad").exists());
        // Readable again: the same identity.
        fs::remove_dir_all(dir.join(KEY_FILE)).unwrap();
        fs::write(dir.join(KEY_FILE), key).unwrap();
        assert_eq!(load_or_create(&dir).unwrap().id, first.id);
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

    #[test]
    fn remembers_unlinks_to_tell_for_30_days() {
        let day = 24 * 60 * 60;
        let mut store = Store::default();
        store.link("a", "Mac");
        store.unlink_and_tell("a", 1000);
        store.unlink_and_tell("never-linked", 1000);
        assert!(!store.is_linked("a"));
        assert!(store.is_unlinking("a", 1000 + 30 * day));
        assert!(!store.is_unlinking("never-linked", 1000));
        assert!(!store.has_unlinking(1000 + 31 * day));
        // Kept on disk.
        let dir = temp_dir("unlinking");
        store.save(&dir).unwrap();
        assert_eq!(Store::load(&dir).unwrap().unlinking, store.unlinking);
        fs::remove_dir_all(&dir).ok();
        // Told, expired, or linked again: dropped.
        let mut told = store.clone();
        assert!(told.drop_unlinking(1000, Some("a")) && told.unlinking.is_empty());
        let mut old = store.clone();
        assert!(old.drop_unlinking(1000 + 31 * day, None) && old.unlinking.is_empty());
        let mut again = store.clone();
        again.link("a", "Mac");
        assert!(again.unlinking.is_empty());
    }
}
