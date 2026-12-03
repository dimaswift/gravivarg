//! Storage backends: one small key/value-file trait, three implementations.
//!
//! - [`DirStorage`] (native): files under a data directory; atomic writes (temp file + fsync +
//!   rename), so a crash never leaves a half-written save.
//! - [`IdbfsStorage`] (emscripten): a [`DirStorage`] on an IDBFS mount. Startup populates the
//!   mount from IndexedDB asynchronously (`ready()` is false until then); writes are flushed with
//!   `FS.syncfs(false)` once per frame. Needs `-lidbfs.js` at link time; without it, or under node
//!   (tests use NODERAWFS host directories), it falls back to the plain file system with a warning.
//! - [`MemoryStorage`]: in-process map (tests, tools). Clones share the same map.
//!
//! Keys are `/`-separated relative paths (`"saves/slot1.gvsave"`, `"settings.json"`), validated by
//! the caller.
use serde::Serialize;
use std::{
    cell::RefCell,
    collections::BTreeMap,
    path::{Path, PathBuf},
    rc::Rc,
};

/// One stored file.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct StoredFile {
    /// Key relative to the storage root, e.g. `"saves/slot1.gvsave"`.
    pub key: String,
    pub size: u64,
    /// Modification time, seconds since the Unix epoch (0 = unknown).
    pub modified: u64,
}

/// A storage failure with what to do about it.
#[derive(Clone, Debug, PartialEq)]
pub struct StorageError {
    pub message: String,
    pub hint: String,
}
impl StorageError {
    pub fn new(message: impl Into<String>, hint: impl Into<String>) -> Self {
        StorageError { message: message.into(), hint: hint.into() }
    }
    fn io(what: &str, path: &Path, e: std::io::Error) -> Self {
        StorageError::new(
            format!("{what} {}: {e}", path.display()),
            "check that the data directory is writable ($GV_DATA_DIR) and the disk is not full",
        )
    }
}
impl std::fmt::Display for StorageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} (hint: {})", self.message, self.hint)
    }
}

/// Where saves and settings live.
pub trait Storage {
    /// `"dir"`, `"idbfs"`, `"memory"`.
    fn name(&self) -> &'static str;
    /// Human-readable location (directory, mount point).
    fn location(&self) -> String;
    /// False while the backend is still loading (browser: IndexedDB populate). Reads and writes
    /// before that fail with a "not ready" error.
    fn ready(&mut self) -> bool {
        true
    }
    fn read(&self, key: &str) -> Result<Option<Vec<u8>>, StorageError>;
    /// First `len` bytes (or the whole file if shorter); headers of large saves.
    fn read_prefix(&self, key: &str, len: usize) -> Result<Option<Vec<u8>>, StorageError> {
        Ok(self.read(key)?.map(|mut b| {
            b.truncate(len);
            b
        }))
    }
    /// Atomic replace.
    fn write(&mut self, key: &str, bytes: &[u8]) -> Result<(), StorageError>;
    /// Returns whether the key existed.
    fn delete(&mut self, key: &str) -> Result<bool, StorageError>;
    /// Atomic rename (replaces `to`). Returns whether `from` existed.
    fn rename(&mut self, from: &str, to: &str) -> Result<bool, StorageError>;
    /// Files directly inside `dir` (`""` = root), sorted by key.
    fn list(&self, dir: &str) -> Result<Vec<StoredFile>, StorageError>;
    /// Push pending writes to durable storage (browser: `FS.syncfs`). Called once per frame.
    fn flush(&mut self) -> Result<(), StorageError> {
        Ok(())
    }
    /// Problems reported asynchronously since the last call (failed browser flushes).
    fn take_warnings(&mut self) -> Vec<String> {
        Vec::new()
    }
}

// ------------------------------------------------------------------------------------ memory

/// key -> (bytes, modification counter)
type MemFiles = BTreeMap<String, (Vec<u8>, u64)>;

/// In-process storage; clones share the same files (tests, tools).
#[derive(Clone, Default)]
pub struct MemoryStorage {
    files: Rc<RefCell<MemFiles>>,
    clock: Rc<RefCell<u64>>,
}
impl MemoryStorage {
    pub fn new() -> Self {
        Self::default()
    }
    fn tick(&self) -> u64 {
        let mut c = self.clock.borrow_mut();
        *c += 1;
        *c
    }
}
impl Storage for MemoryStorage {
    fn name(&self) -> &'static str {
        "memory"
    }
    fn location(&self) -> String {
        "memory".into()
    }
    fn read(&self, key: &str) -> Result<Option<Vec<u8>>, StorageError> {
        Ok(self.files.borrow().get(key).map(|(b, _)| b.clone()))
    }
    fn write(&mut self, key: &str, bytes: &[u8]) -> Result<(), StorageError> {
        let t = self.tick();
        self.files.borrow_mut().insert(key.to_string(), (bytes.to_vec(), t));
        Ok(())
    }
    fn delete(&mut self, key: &str) -> Result<bool, StorageError> {
        Ok(self.files.borrow_mut().remove(key).is_some())
    }
    fn rename(&mut self, from: &str, to: &str) -> Result<bool, StorageError> {
        let mut f = self.files.borrow_mut();
        match f.remove(from) {
            Some(v) => {
                f.insert(to.to_string(), v);
                Ok(true)
            }
            None => Ok(false),
        }
    }
    fn list(&self, dir: &str) -> Result<Vec<StoredFile>, StorageError> {
        let prefix = if dir.is_empty() { String::new() } else { format!("{}/", dir.trim_end_matches('/')) };
        Ok(self
            .files
            .borrow()
            .iter()
            .filter(|(k, _)| k.starts_with(&prefix) && !k[prefix.len()..].contains('/'))
            .map(|(k, (b, t))| StoredFile { key: k.clone(), size: b.len() as u64, modified: *t })
            .collect())
    }
}

// ------------------------------------------------------------------------------------ directory

/// Files under a root directory (created on first write).
pub struct DirStorage {
    root: PathBuf,
}
impl DirStorage {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        DirStorage { root: root.into() }
    }
    pub fn root(&self) -> &Path {
        &self.root
    }
    fn path(&self, key: &str) -> PathBuf {
        self.root.join(key)
    }
}
fn mtime(m: &std::fs::Metadata) -> u64 {
    m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs())
}
impl Storage for DirStorage {
    fn name(&self) -> &'static str {
        "dir"
    }
    fn location(&self) -> String {
        self.root.display().to_string()
    }
    fn read(&self, key: &str) -> Result<Option<Vec<u8>>, StorageError> {
        let p = self.path(key);
        match std::fs::read(&p) {
            Ok(b) => Ok(Some(b)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(StorageError::io("read", &p, e)),
        }
    }
    fn read_prefix(&self, key: &str, len: usize) -> Result<Option<Vec<u8>>, StorageError> {
        use std::io::Read;
        let p = self.path(key);
        let f = match std::fs::File::open(&p) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(StorageError::io("open", &p, e)),
        };
        let mut buf = Vec::with_capacity(len.min(1 << 20));
        f.take(len as u64).read_to_end(&mut buf).map_err(|e| StorageError::io("read", &p, e))?;
        Ok(Some(buf))
    }
    fn write(&mut self, key: &str, bytes: &[u8]) -> Result<(), StorageError> {
        use std::io::Write;
        let p = self.path(key);
        if let Some(dir) = p.parent() {
            std::fs::create_dir_all(dir).map_err(|e| StorageError::io("create directory", dir, e))?;
        }
        let tmp = p.with_extension(format!("{}.tmp", p.extension().and_then(|e| e.to_str()).unwrap_or("")));
        let mut f = std::fs::File::create(&tmp).map_err(|e| StorageError::io("create", &tmp, e))?;
        f.write_all(bytes).map_err(|e| StorageError::io("write", &tmp, e))?;
        f.sync_all().map_err(|e| StorageError::io("sync", &tmp, e))?;
        drop(f);
        std::fs::rename(&tmp, &p).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            StorageError::io("rename into", &p, e)
        })
    }
    fn delete(&mut self, key: &str) -> Result<bool, StorageError> {
        let p = self.path(key);
        match std::fs::remove_file(&p) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(StorageError::io("delete", &p, e)),
        }
    }
    fn rename(&mut self, from: &str, to: &str) -> Result<bool, StorageError> {
        let (a, b) = (self.path(from), self.path(to));
        match std::fs::rename(&a, &b) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(StorageError::io("rename", &a, e)),
        }
    }
    fn list(&self, dir: &str) -> Result<Vec<StoredFile>, StorageError> {
        let d = if dir.is_empty() { self.root.clone() } else { self.path(dir) };
        let rd = match std::fs::read_dir(&d) {
            Ok(rd) => rd,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(StorageError::io("list", &d, e)),
        };
        let mut out = Vec::new();
        for ent in rd.flatten() {
            let Ok(m) = ent.metadata() else { continue };
            let name = ent.file_name().to_string_lossy().to_string();
            if !m.is_file() || name.starts_with('.') || name.ends_with(".tmp") {
                continue;
            }
            let key = if dir.is_empty() { name } else { format!("{}/{name}", dir.trim_end_matches('/')) };
            out.push(StoredFile { key, size: m.len(), modified: mtime(&m) });
        }
        out.sort_by(|a, b| a.key.cmp(&b.key));
        Ok(out)
    }
}

/// Native data directory: `$GV_DATA_DIR`, else `.gravivarg/` in the working directory for dev
/// (debug) builds, else the per-user application data directory
/// (`~/Library/Application Support/gravivarg` on macOS, `$XDG_DATA_HOME/gravivarg` or
/// `~/.local/share/gravivarg` elsewhere).
pub fn default_data_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("GV_DATA_DIR").filter(|d| !d.is_empty()) {
        return PathBuf::from(d);
    }
    if cfg!(debug_assertions) || cfg!(target_os = "emscripten") {
        return PathBuf::from(".gravivarg");
    }
    let home = std::env::var_os("HOME").map(PathBuf::from);
    if cfg!(target_os = "macos") {
        if let Some(h) = home {
            return h.join("Library/Application Support/gravivarg");
        }
    } else if let Some(x) = std::env::var_os("XDG_DATA_HOME").filter(|d| !d.is_empty()) {
        return PathBuf::from(x).join("gravivarg");
    } else if let Some(h) = home {
        return h.join(".local/share/gravivarg");
    }
    PathBuf::from(".gravivarg")
}

// ------------------------------------------------------------------------------------ IDBFS

#[cfg(target_os = "emscripten")]
pub use idbfs::IdbfsStorage;

#[cfg(target_os = "emscripten")]
mod idbfs {
    use super::*;
    use std::ffi::{CString, c_char, c_int};

    unsafe extern "C" {
        fn emscripten_run_script(script: *const c_char);
        fn emscripten_run_script_int(script: *const c_char) -> c_int;
        fn emscripten_run_script_string(script: *const c_char) -> *const c_char;
    }
    fn run(script: &str) {
        if let Ok(c) = CString::new(script) {
            unsafe { emscripten_run_script(c.as_ptr()) }
        }
    }
    fn run_int(script: &str) -> i32 {
        CString::new(script).map_or(-100, |c| unsafe { emscripten_run_script_int(c.as_ptr()) })
    }

    /// Browser persistence: [`DirStorage`] on an IDBFS mount, flushed with `FS.syncfs`.
    ///
    /// State lives in `globalThis.__gv_persist` (JS): `ready` = 0 populating, 1 ready (IDBFS),
    /// 2 ready (no IDBFS: node or not linked), -1 failed; `flushing`, `error`.
    pub struct IdbfsStorage {
        dir: DirStorage,
        state: i32,
        dirty: bool,
        warned: bool,
    }

    impl IdbfsStorage {
        /// Mount (once) and start populating from IndexedDB. `dir` is an absolute path in the
        /// emscripten FS, e.g. `/gravivarg`.
        pub fn new(dir: impl Into<PathBuf>) -> Self {
            let dir: PathBuf = dir.into();
            let d = dir.display().to_string().replace('\\', "/").replace('"', "");
            run(&format!(
                r#"(function(){{try{{
  var g = globalThis.__gv_persist || (globalThis.__gv_persist = {{mounts: {{}}, ready: 0, flushing: 0, error: ""}});
  if (g.mounts["{d}"]) return;
  g.mounts["{d}"] = true;
  var node = (typeof ENVIRONMENT_IS_NODE != "undefined") && ENVIRONMENT_IS_NODE;
  var idb = (typeof FS != "undefined") && FS.filesystems && FS.filesystems.IDBFS;
  if (node || !idb) {{ g.ready = 2; g.error = node ? "" : "IDBFS not linked (-lidbfs.js): saves last until the page is closed"; return; }}
  try {{ FS.mkdirTree("{d}"); }} catch (e) {{}}
  FS.mount(idb, {{}}, "{d}");
  g.ready = 0;
  FS.syncfs(true, function (err) {{ if (err) {{ g.ready = -1; g.error = "IndexedDB load failed: " + err; }} else {{ g.ready = 1; }} }});
}}catch(e){{ var g2 = globalThis.__gv_persist || (globalThis.__gv_persist = {{}}); g2.ready = -1; g2.error = String(e); }}}})()"#
            ));
            IdbfsStorage { dir: DirStorage::new(dir), state: 0, dirty: false, warned: false }
        }
        fn not_ready(&self) -> StorageError {
            StorageError::new("browser storage is still loading saved data from IndexedDB", "retry after the next frame")
        }
        fn check(&mut self) -> Result<(), StorageError> {
            if self.ready() { Ok(()) } else { Err(self.not_ready()) }
        }
    }

    impl Storage for IdbfsStorage {
        fn name(&self) -> &'static str {
            "idbfs"
        }
        fn location(&self) -> String {
            format!("idbfs:{}", self.dir.location())
        }
        fn ready(&mut self) -> bool {
            if self.state <= 0 {
                self.state = run_int("(globalThis.__gv_persist && globalThis.__gv_persist.ready) | 0");
                if self.state == -1 && !self.warned {
                    self.warned = true;
                    log::error!(target: "persist", "browser storage failed; saves only last until the page closes: {}", js_error());
                    self.state = 2; // degrade to the in-memory FS instead of failing every call
                }
                if self.state == 2 && !self.warned {
                    let e = js_error();
                    if !e.is_empty() {
                        self.warned = true;
                        log::warn!(target: "persist", "{e}");
                    }
                }
            }
            self.state > 0
        }
        fn read(&self, key: &str) -> Result<Option<Vec<u8>>, StorageError> {
            if self.state <= 0 {
                return Err(self.not_ready());
            }
            self.dir.read(key)
        }
        fn read_prefix(&self, key: &str, len: usize) -> Result<Option<Vec<u8>>, StorageError> {
            if self.state <= 0 {
                return Err(self.not_ready());
            }
            self.dir.read_prefix(key, len)
        }
        fn write(&mut self, key: &str, bytes: &[u8]) -> Result<(), StorageError> {
            self.check()?;
            self.dir.write(key, bytes)?;
            self.dirty = true;
            Ok(())
        }
        fn delete(&mut self, key: &str) -> Result<bool, StorageError> {
            self.check()?;
            let r = self.dir.delete(key)?;
            self.dirty |= r;
            Ok(r)
        }
        fn rename(&mut self, from: &str, to: &str) -> Result<bool, StorageError> {
            self.check()?;
            let r = self.dir.rename(from, to)?;
            self.dirty |= r;
            Ok(r)
        }
        fn list(&self, dir: &str) -> Result<Vec<StoredFile>, StorageError> {
            if self.state <= 0 {
                return Err(self.not_ready());
            }
            self.dir.list(dir)
        }
        fn flush(&mut self) -> Result<(), StorageError> {
            if self.state == 2 {
                self.dirty = false; // no IDBFS (node / not linked): nothing to sync
                return Ok(());
            }
            if !self.dirty || self.state != 1 {
                return Ok(());
            }
            // One syncfs at a time; a write during a flush is picked up by the next one.
            if run_int("(globalThis.__gv_persist && globalThis.__gv_persist.flushing) | 0") != 0 {
                return Ok(());
            }
            self.dirty = false;
            run(r#"(function(){try{var g = globalThis.__gv_persist; g.flushing = 1;
  FS.syncfs(false, function (err) { g.flushing = 0; if (err) { g.flush_error = "IndexedDB write failed: " + err; } });
}catch(e){ var g2 = globalThis.__gv_persist; if (g2) { g2.flushing = 0; g2.flush_error = String(e); } }})()"#);
            Ok(())
        }
        fn take_warnings(&mut self) -> Vec<String> {
            let has = run_int("(globalThis.__gv_persist && globalThis.__gv_persist.flush_error) ? 1 : 0");
            if has == 0 {
                return Vec::new();
            }
            self.dirty = true; // retry next frame
            run("globalThis.__gv_persist.flush_error = undefined;");
            vec!["browser storage flush (FS.syncfs) failed; will retry".into()]
        }
    }

    fn js_error() -> String {
        let Ok(c) = CString::new("(globalThis.__gv_persist && globalThis.__gv_persist.error) || ''") else { return String::new() };
        let p = unsafe { emscripten_run_script_string(c.as_ptr()) };
        if p.is_null() {
            return String::new();
        }
        unsafe { std::ffi::CStr::from_ptr(p) }.to_string_lossy().into_owned()
    }
}

/// The platform default: [`DirStorage`] natively, [`IdbfsStorage`] in the browser.
pub fn default_storage(data_dir: Option<PathBuf>) -> Box<dyn Storage> {
    #[cfg(not(target_os = "emscripten"))]
    {
        Box::new(DirStorage::new(data_dir.unwrap_or_else(default_data_dir)))
    }
    #[cfg(target_os = "emscripten")]
    {
        Box::new(IdbfsStorage::new(data_dir.unwrap_or_else(|| PathBuf::from("/gravivarg"))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exercise(s: &mut dyn Storage) {
        assert!(s.ready());
        assert_eq!(s.read("saves/a.gvsave").unwrap(), None);
        assert_eq!(s.list("saves").unwrap(), vec![]);
        s.write("saves/a.gvsave", b"one").unwrap();
        s.write("saves/b.gvsave", b"two!").unwrap();
        s.write("settings.json", b"{}").unwrap();
        s.write("saves/a.gvsave", b"uno").unwrap(); // replace
        assert_eq!(s.read("saves/a.gvsave").unwrap().unwrap(), b"uno");
        assert_eq!(s.read_prefix("saves/b.gvsave", 2).unwrap().unwrap(), b"tw");
        let keys: Vec<String> = s.list("saves").unwrap().into_iter().map(|f| f.key).collect();
        assert_eq!(keys, ["saves/a.gvsave", "saves/b.gvsave"]);
        assert_eq!(s.list("").unwrap().len(), 1, "root lists only settings.json");
        assert!(s.rename("saves/a.gvsave", "saves/c.gvsave").unwrap());
        assert!(!s.rename("saves/a.gvsave", "saves/d.gvsave").unwrap());
        assert!(s.delete("saves/b.gvsave").unwrap());
        assert!(!s.delete("saves/b.gvsave").unwrap());
        let keys: Vec<String> = s.list("saves").unwrap().into_iter().map(|f| f.key).collect();
        assert_eq!(keys, ["saves/c.gvsave"]);
        s.flush().unwrap();
    }

    #[test]
    fn memory_storage() {
        let mut m = MemoryStorage::new();
        exercise(&mut m);
        let shared = m.clone();
        assert!(shared.read("saves/c.gvsave").unwrap().is_some(), "clones share data");
    }

    #[test]
    fn dir_storage_atomic() {
        let root = std::env::temp_dir().join(format!("gv_persist_unit_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut d = DirStorage::new(&root);
        exercise(&mut d);
        let leftovers: Vec<_> = std::fs::read_dir(root.join("saves")).unwrap().flatten().map(|e| e.file_name()).collect();
        assert_eq!(leftovers.len(), 1, "no temp files left: {leftovers:?}");
        let _ = std::fs::remove_dir_all(&root);
    }
}
