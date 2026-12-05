//! Secret env var values, kept outside the project.
//!
//! An env entry `"key": { "secret": true }` holds no value in the file. The value lives in the
//! OS secret store (Windows Credential Manager, macOS Keychain, Linux Secret Service), one entry
//! per env file + key. Without an OS store (Linux without Secret Service) values go to
//! `<data dir>/beep/secrets.json`, AES-128-GCM encrypted with a key from `/etc/machine-id`
//! (weak: anyone with access to this machine can decrypt).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use aes_gcm::aead::{Aead, AeadCore, KeyInit, OsRng};
use aes_gcm::{Aes128Gcm, Key, Nonce};

const SERVICE: &str = "beep";
const NONCE_LEN: usize = 12;

enum Backend {
    #[cfg(not(test))]
    Keyring,
    File(FileStore),
    /// Neither store works: reads find nothing, writes fail.
    None(String),
    #[cfg(test)]
    Memory(Mutex<BTreeMap<String, String>>),
}

static BACKEND: OnceLock<Backend> = OnceLock::new();

fn backend() -> &'static Backend {
    BACKEND.get_or_init(open_backend)
}

#[cfg(test)]
fn open_backend() -> Backend {
    Backend::Memory(Mutex::new(BTreeMap::new()))
}

#[cfg(not(test))]
fn open_backend() -> Backend {
    // NoEntry = the store answers; any other error = no usable OS store.
    let probe = keyring::Entry::new(SERVICE, "__beep_probe__").and_then(|e| e.get_password());
    if matches!(probe, Ok(_) | Err(keyring::Error::NoEntry)) {
        return Backend::Keyring;
    }
    match FileStore::open_default() {
        Ok(f) => Backend::File(f),
        Err(e) => Backend::None(e),
    }
}

/// True when secrets fall back to the machine-id encrypted file (or no store at all).
pub fn is_weak() -> bool {
    matches!(backend(), Backend::File(_) | Backend::None(_))
}

/// Store account of `key` in env file `file`: canonical folder + file name, so the same file
/// always maps to the same entry (the file itself may not exist yet, e.g. after a rename).
fn account(file: &Path, key: &str) -> String {
    let dir = file.parent().map(|d| fs::canonicalize(d).unwrap_or_else(|_| d.to_path_buf()));
    let path = match (dir, file.file_name()) {
        (Some(d), Some(n)) => d.join(n),
        _ => file.to_path_buf(),
    };
    format!("{}#{key}", path.display())
}

/// Stored value of `key` in env file `file`; Ok(None) when not set.
pub fn get(file: &Path, key: &str) -> Result<Option<String>, String> {
    let acc = account(file, key);
    match backend() {
        #[cfg(not(test))]
        Backend::Keyring => match keyring::Entry::new(SERVICE, &acc).and_then(|e| e.get_password()) {
            Ok(v) => Ok(Some(v)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(format!("Secret store: {e}")),
        },
        Backend::File(f) => f.get(&acc),
        Backend::None(_) => Ok(None),
        #[cfg(test)]
        Backend::Memory(m) => Ok(m.lock().map_err(|e| e.to_string())?.get(&acc).cloned()),
    }
}

pub fn set(file: &Path, key: &str, value: &str) -> Result<(), String> {
    let acc = account(file, key);
    match backend() {
        #[cfg(not(test))]
        Backend::Keyring => keyring::Entry::new(SERVICE, &acc)
            .and_then(|e| e.set_password(value))
            .map_err(|e| format!("Secret store: {e}")),
        Backend::File(f) => f.set(&acc, Some(value)),
        Backend::None(e) => Err(format!("No secret store: {e}")),
        #[cfg(test)]
        Backend::Memory(m) => {
            m.lock().map_err(|e| e.to_string())?.insert(acc, value.to_string());
            Ok(())
        }
    }
}

/// Remove a stored value; missing is fine.
pub fn delete(file: &Path, key: &str) -> Result<(), String> {
    let acc = account(file, key);
    match backend() {
        #[cfg(not(test))]
        Backend::Keyring => match keyring::Entry::new(SERVICE, &acc).and_then(|e| e.delete_credential()) {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(format!("Secret store: {e}")),
        },
        Backend::File(f) => f.set(&acc, None),
        Backend::None(_) => Ok(()),
        #[cfg(test)]
        Backend::Memory(m) => {
            m.lock().map_err(|e| e.to_string())?.remove(&acc);
            Ok(())
        }
    }
}

/// Move a stored value from one env file to another (env rename). Nothing stored = no-op.
pub fn rename(from: &Path, to: &Path, key: &str) -> Result<(), String> {
    if let Some(v) = get(from, key)? {
        set(to, key, &v)?;
        delete(from, key)?;
    }
    Ok(())
}

/// Encrypted fallback file: `{ account: hex(nonce + ciphertext) }`.
struct FileStore {
    path: PathBuf,
    cipher: Aes128Gcm,
    lock: Mutex<()>,
}

impl FileStore {
    #[cfg_attr(test, allow(dead_code))]
    fn open_default() -> Result<Self, String> {
        let id = ["/etc/machine-id", "/var/lib/dbus/machine-id"]
            .iter()
            .find_map(|p| fs::read_to_string(p).ok())
            .ok_or("no OS secret store and no machine-id")?;
        let key = hex_decode(id.trim())
            .filter(|k| k.len() == 16)
            .ok_or("machine-id is not 32 hex chars")?;
        let base = std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
            .ok_or("no data folder (HOME not set)")?;
        Ok(Self::new(base.join(SERVICE).join("secrets.json"), &key))
    }

    fn new(path: PathBuf, key: &[u8]) -> Self {
        Self { path, cipher: Aes128Gcm::new(Key::<Aes128Gcm>::from_slice(key)), lock: Mutex::new(()) }
    }

    fn read(&self) -> Result<BTreeMap<String, String>, String> {
        match fs::read_to_string(&self.path) {
            Ok(t) => serde_json::from_str(&t).map_err(|e| format!("Bad '{}': {e}", self.path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
            Err(e) => Err(format!("Cannot read '{}': {e}", self.path.display())),
        }
    }

    fn get(&self, acc: &str) -> Result<Option<String>, String> {
        let _g = self.lock.lock().map_err(|e| e.to_string())?;
        let Some(hex) = self.read()?.remove(acc) else { return Ok(None) };
        let raw = hex_decode(&hex).filter(|r| r.len() > NONCE_LEN).ok_or("Corrupt secret entry")?;
        let (nonce, data) = raw.split_at(NONCE_LEN);
        let plain = self
            .cipher
            .decrypt(Nonce::from_slice(nonce), data)
            .map_err(|_| "Cannot decrypt secret (machine-id changed?)")?;
        String::from_utf8(plain).map(Some).map_err(|e| e.to_string())
    }

    /// Set (`Some`) or remove (`None`) one entry. Atomic write, owner-only on Unix.
    fn set(&self, acc: &str, value: Option<&str>) -> Result<(), String> {
        let _g = self.lock.lock().map_err(|e| e.to_string())?;
        let mut map = self.read()?;
        match value {
            Some(v) => {
                let nonce = Aes128Gcm::generate_nonce(&mut OsRng);
                let mut raw = nonce.to_vec();
                raw.extend(self.cipher.encrypt(&nonce, v.as_bytes()).map_err(|e| e.to_string())?);
                map.insert(acc.to_string(), hex_encode(&raw));
            }
            None => {
                if map.remove(acc).is_none() {
                    return Ok(());
                }
            }
        }
        let err = |e: std::io::Error| format!("Cannot write '{}': {e}", self.path.display());
        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir).map_err(err)?;
        }
        let tmp = self.path.with_extension("json.tmp");
        fs::write(&tmp, serde_json::to_string_pretty(&map).map_err(|e| e.to_string())?).map_err(err)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600)).map_err(err)?;
        }
        fs::rename(&tmp, &self.path).map_err(err)
    }
}

fn hex_encode(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn hex_decode(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_memory_get_set_rename_delete() {
        let dir = std::env::temp_dir().join(format!("beep-secrets-{}", std::process::id()));
        let (a, b) = (dir.join("env.a.json"), dir.join("env.b.json"));
        assert_eq!(get(&a, "k").unwrap(), None);
        set(&a, "k", "v").unwrap();
        assert_eq!(get(&a, "k").unwrap().as_deref(), Some("v"));
        rename(&a, &b, "k").unwrap();
        assert_eq!(get(&a, "k").unwrap(), None);
        assert_eq!(get(&b, "k").unwrap().as_deref(), Some("v"));
        delete(&b, "k").unwrap();
        assert_eq!(get(&b, "k").unwrap(), None);
    }

    #[test]
    fn test_file_store_encrypts() {
        let dir = std::env::temp_dir().join(format!("beep-secrets-file-{}", std::process::id()));
        let path = dir.join("secrets.json");
        let store = FileStore::new(path.clone(), &[7u8; 16]);
        store.set("f#k", Some("hunter2")).unwrap();
        assert_eq!(store.get("f#k").unwrap().as_deref(), Some("hunter2"));
        assert!(!fs::read_to_string(&path).unwrap().contains("hunter2"));
        // Other key cannot decrypt.
        assert!(FileStore::new(path.clone(), &[8u8; 16]).get("f#k").is_err());
        store.set("f#k", None).unwrap();
        assert_eq!(store.get("f#k").unwrap(), None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_hex() {
        assert_eq!(hex_decode(&hex_encode(&[0, 255, 16])), Some(vec![0, 255, 16]));
        assert_eq!(hex_decode("abc"), None);
        assert_eq!(hex_decode("zz"), None);
    }
}
