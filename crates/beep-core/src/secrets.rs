//! Secret env var values, kept outside the project.
//!
//! An env entry `"key": { "secret": true }` holds no value in the file. Values live in one
//! encrypted file `<data dir>/beep/secrets.json` (AES-128-GCM), keyed by env file + key. The
//! encryption key is one random entry in the OS secret store (Windows Credential Manager, macOS
//! Keychain, Linux Secret Service), so values have no OS size limit and the OS asks once.
//! Without an OS store (Linux without Secret Service) the key comes from `/etc/machine-id` and
//! values go to `secrets.machine.json` (weak: anyone with access to this machine can decrypt).

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use aes_gcm::aead::{Aead, AeadCore, KeyInit, OsRng};
use aes_gcm::{Aes128Gcm, Key, Nonce};

#[cfg(not(test))]
const SERVICE: &str = "beep";
const NONCE_LEN: usize = 12;

enum Backend {
    /// Encrypted file; `true` = machine-id key (weak).
    Store(FileStore, bool),
    /// No key source: reads find nothing, writes fail.
    #[cfg_attr(test, allow(dead_code))]
    None(String),
}

static BACKEND: OnceLock<Backend> = OnceLock::new();

fn backend() -> &'static Backend {
    BACKEND.get_or_init(open_backend)
}

#[cfg(test)]
fn open_backend() -> Backend {
    let dir = std::env::temp_dir().join(format!("beep-secrets-test-{}", std::process::id()));
    Backend::Store(FileStore::new(dir.join("secrets.json"), &[1u8; 16]), false)
}

#[cfg(not(test))]
fn open_backend() -> Backend {
    let Some(dir) = data_dir() else { return Backend::None("no data folder".into()) };
    // Locked: two first-run processes must not each create a different key.
    match with_lock(&dir, master_key) {
        Ok(k) => Backend::Store(FileStore::new(dir.join("secrets.json"), &k), false),
        // A keychain store exists: a keychain error (locked, dbus down) must not switch stores.
        // shortcut: retried on next app start only (backend is chosen once per process).
        Err(e) if dir.join("secrets.json").exists() => Backend::None(format!("OS secret store unavailable: {e}")),
        // Own file: values under two keys never mix.
        Err(e) => match machine_key() {
            Some(k) => Backend::Store(FileStore::new(dir.join("secrets.machine.json"), &k), true),
            None => Backend::None(format!("no OS secret store ({e}) and no machine-id")),
        },
    }
}

/// `<data dir>/beep`: %APPDATA%, ~/Library/Application Support, $XDG_DATA_HOME or ~/.local/share.
#[cfg(not(test))]
fn data_dir() -> Option<PathBuf> {
    let env = |k: &str| std::env::var_os(k).map(PathBuf::from);
    let base = if cfg!(windows) {
        env("APPDATA")
    } else if cfg!(target_os = "macos") {
        env("HOME").map(|h| h.join("Library/Application Support"))
    } else {
        env("XDG_DATA_HOME").or_else(|| env("HOME").map(|h| h.join(".local/share")))
    };
    base.map(|b| b.join(SERVICE))
}

/// The file key from the OS store, created on first use.
#[cfg(not(test))]
fn master_key() -> Result<Vec<u8>, String> {
    let entry = keyring::Entry::new(SERVICE, "master-key").map_err(|e| e.to_string())?;
    let hex = match entry.get_password() {
        Ok(h) => h,
        Err(keyring::Error::NoEntry) => {
            entry
                .set_password(&hex_encode(&Aes128Gcm::generate_key(&mut OsRng)))
                .map_err(|e| e.to_string())?;
            // Read back: two first-run instances both end up with the last key set.
            entry.get_password().map_err(|e| e.to_string())?
        }
        Err(e) => return Err(e.to_string()),
    };
    hex_decode(&hex).filter(|k| k.len() == 16).ok_or_else(|| "bad master key".into())
}

#[cfg(not(test))]
fn machine_key() -> Option<Vec<u8>> {
    let id = ["/etc/machine-id", "/var/lib/dbus/machine-id"].iter().find_map(|p| fs::read_to_string(p).ok())?;
    hex_decode(id.trim()).filter(|k| k.len() == 16)
}

/// Run `f` holding the cross-process lock `<dir>/secrets.lock` (GUI and CLI share the store).
fn with_lock<T>(dir: &Path, f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    fs::create_dir_all(dir).map_err(|e| format!("Cannot create '{}': {e}", dir.display()))?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .write(true) // Windows LockFileEx needs write (append is not enough)
        .truncate(false)
        .open(dir.join("secrets.lock"))
        .map_err(|e| format!("Cannot open secret store lock: {e}"))?;
    lock.lock().map_err(|e| format!("Cannot lock secret store: {e}"))?;
    f() // unlocked when `lock` drops
}

/// True when secrets use the machine-id key (or no store at all).
pub fn is_weak() -> bool {
    matches!(backend(), Backend::Store(_, true) | Backend::None(_))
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
    match backend() {
        Backend::Store(f, _) => f.get(&account(file, key)),
        Backend::None(_) => Ok(None),
    }
}

pub fn set(file: &Path, key: &str, value: &str) -> Result<(), String> {
    match backend() {
        Backend::Store(f, _) => {
            let sealed = f.seal(value)?;
            f.update(|m| {
                m.insert(account(file, key), sealed);
                true
            })
        }
        Backend::None(e) => Err(format!("No secret store: {e}")),
    }
}

/// Remove every stored value of env file `file` (one write, by account prefix, so a broken
/// file still gets cleaned); none stored is fine.
pub fn delete_file(file: &Path) -> Result<(), String> {
    match backend() {
        Backend::Store(f, _) => {
            let prefix = account(file, "");
            f.update(|m| {
                let before = m.len();
                m.retain(|acc, _| !acc.starts_with(&prefix));
                m.len() != before
            })
        }
        Backend::None(_) => Ok(()),
    }
}

/// Move every stored value of each `(from file, to file)` in one write (env rename).
pub fn rename_files(moves: &[(PathBuf, PathBuf)]) -> Result<(), String> {
    match backend() {
        Backend::Store(f, _) => {
            let prefixes: Vec<(String, String)> = moves.iter().map(|(a, b)| (account(a, ""), account(b, ""))).collect();
            f.update(|m| {
                let mut changed = false;
                for (from, to) in &prefixes {
                    let keys: Vec<String> = m.keys().filter(|acc| acc.starts_with(from)).cloned().collect();
                    for acc in keys {
                        if let Some(v) = m.remove(&acc) {
                            m.insert(format!("{to}{}", &acc[from.len()..]), v);
                            changed = true;
                        }
                    }
                }
                changed
            })
        }
        Backend::None(_) => Ok(()),
    }
}

/// Encrypted file: `{ account: hex(nonce + ciphertext) }`.
struct FileStore {
    path: PathBuf,
    cipher: Aes128Gcm,
    lock: Mutex<()>,
}

impl FileStore {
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

    fn seal(&self, value: &str) -> Result<String, String> {
        let nonce = Aes128Gcm::generate_nonce(&mut OsRng);
        let mut raw = nonce.to_vec();
        raw.extend(self.cipher.encrypt(&nonce, value.as_bytes()).map_err(|e| e.to_string())?);
        Ok(hex_encode(&raw))
    }

    fn get(&self, acc: &str) -> Result<Option<String>, String> {
        let _g = self.lock.lock().map_err(|e| e.to_string())?;
        let Some(hex) = self.read()?.remove(acc) else { return Ok(None) };
        let raw = hex_decode(&hex).filter(|r| r.len() > NONCE_LEN).ok_or("Corrupt secret entry")?;
        let (nonce, data) = raw.split_at(NONCE_LEN);
        let plain = self
            .cipher
            .decrypt(Nonce::from_slice(nonce), data)
            .map_err(|_| "Cannot decrypt secret (store key changed?)")?;
        String::from_utf8(plain).map(Some).map_err(|e| e.to_string())
    }

    /// Read-modify-write under the in-process and the cross-process lock; `edit` returns false
    /// when nothing changed (no write). Atomic write, owner-only on Unix from creation.
    fn update(&self, edit: impl FnOnce(&mut BTreeMap<String, String>) -> bool) -> Result<(), String> {
        let _g = self.lock.lock().map_err(|e| e.to_string())?;
        let dir = self.path.parent().unwrap_or(Path::new("."));
        with_lock(dir, || {
            let mut map = self.read()?;
            if !edit(&mut map) {
                return Ok(());
            }
            let err = |e: std::io::Error| format!("Cannot write '{}': {e}", self.path.display());
            let text = serde_json::to_string_pretty(&map).map_err(|e| e.to_string())?;
            let tmp = self.path.with_extension("json.tmp");
            // A leftover tmp may have looser permissions: recreate it (safe, we hold the lock).
            let _ = fs::remove_file(&tmp);
            let mut opts = fs::OpenOptions::new();
            opts.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }
            opts.open(&tmp).and_then(|mut f| f.write_all(text.as_bytes())).map_err(err)?;
            fs::rename(&tmp, &self.path).map_err(err)
        })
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
    fn test_get_set_rename_delete() {
        let dir = std::env::temp_dir().join(format!("beep-secrets-api-{}", std::process::id()));
        let (a, b) = (dir.join("env.a.json"), dir.join("env.b.json"));
        assert_eq!(get(&a, "k").unwrap(), None);
        set(&a, "k", "v").unwrap();
        set(&a, "k2", "v2").unwrap();
        assert_eq!(get(&a, "k").unwrap().as_deref(), Some("v"));
        rename_files(&[(a.clone(), b.clone())]).unwrap();
        assert_eq!(get(&a, "k").unwrap(), None);
        assert_eq!(get(&b, "k").unwrap().as_deref(), Some("v"));
        assert_eq!(get(&b, "k2").unwrap().as_deref(), Some("v2"));
        delete_file(&b).unwrap();
        assert_eq!(get(&b, "k").unwrap(), None);
        assert_eq!(get(&b, "k2").unwrap(), None);
    }

    #[test]
    fn test_file_store_encrypts() {
        let dir = std::env::temp_dir().join(format!("beep-secrets-file-{}", std::process::id()));
        let path = dir.join("secrets.json");
        let store = FileStore::new(path.clone(), &[7u8; 16]);
        let sealed = store.seal("hunter2").unwrap();
        store.update(|m| m.insert("f#k".into(), sealed).is_none()).unwrap();
        assert_eq!(store.get("f#k").unwrap().as_deref(), Some("hunter2"));
        assert!(!fs::read_to_string(&path).unwrap().contains("hunter2"));
        // Other key cannot decrypt.
        assert!(FileStore::new(path.clone(), &[8u8; 16]).get("f#k").is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_hex() {
        assert_eq!(hex_decode(&hex_encode(&[0, 255, 16])), Some(vec![0, 255, 16]));
        assert_eq!(hex_decode("abc"), None);
        assert_eq!(hex_decode("zz"), None);
    }
}
