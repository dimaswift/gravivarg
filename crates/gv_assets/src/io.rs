//! Async IO backends behind one completion-queue trait, polled once per frame on the main thread.
//!
//! | backend | where | reads | decode | sync helpers |
//! |---|---|---|---|---|
//! | [`ThreadPoolBackend`] | native default | worker threads (std::fs, seek + read) | on the worker | yes |
//! | [`SyncBackend`] | wasm default (node tests, MEMFS / NODERAWFS, preloaded files) | inside `poll` | main thread, budgeted | yes |
//! | `WebFetchBackend` | browser, opt-in: [`web_fetch_backend`] | JS `fetch()` + HTTP Range (`js/gv_io.js`) | main thread, budgeted | no |
//!
//! "Sync helpers" = `read_now` / `list_root` / `stamp`: blocking reads used to mount packages
//! immediately, load scenes synchronously from the control plane and poll mtimes (hot reload).
//! The browser has none of them, so mounting reads `<root>/index.json` asynchronously
//! (see [`RootListing`]) and scenes load through the loading gate.
use crate::decode::{AssetData, DecodeKind};
use gv_core::snapshot::fnv1a;
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    fmt,
    path::{Path, PathBuf},
};

pub type IoId = u64;

/// One read: a whole file or a byte range of it (archive entries).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IoRequest {
    /// Native: file system path. Web: URL (relative to the page or absolute).
    pub location: String,
    /// `(offset, len)`; `None` = whole file.
    pub range: Option<(u64, u64)>,
    /// Decode on the IO worker if the backend can (`decodes_off_thread`); otherwise raw bytes.
    pub decode: Option<DecodeKind>,
    /// FNV-1a 64 the bytes must hash to (GVPK entries).
    pub expect_hash: Option<u64>,
    /// `Some(raw_len)`: the (hash-checked) bytes are a DEFLATE stream to inflate into exactly
    /// `raw_len` bytes (compressed GVPK v2 entries, [`crate::gvpk::unpack`]).
    pub inflate: Option<u64>,
}

/// Modification stamp of a loose file (hot reload).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileStamp {
    pub mtime_ns: u64,
    pub size: u64,
}

#[derive(Debug)]
pub enum IoPayload {
    Raw(Vec<u8>),
    Decoded(Result<AssetData, String>),
}

#[derive(Debug)]
pub struct IoCompletion {
    pub id: IoId,
    pub result: Result<IoPayload, IoError>,
    /// Bytes read from storage / network.
    pub bytes_read: usize,
    pub stamp: Option<FileStamp>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum IoError {
    NotFound(String),
    Http(i32, String),
    Cancelled,
    Unsupported(String),
    Other(String),
}
impl fmt::Display for IoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            IoError::NotFound(l) => write!(f, "file not found: {l}"),
            IoError::Http(s, l) => write!(f, "HTTP {s} for {l}"),
            IoError::Cancelled => write!(f, "cancelled"),
            IoError::Unsupported(m) => write!(f, "unsupported: {m}"),
            IoError::Other(m) => write!(f, "{m}"),
        }
    }
}

/// A package root's contents: package folders (with their file lists) and `.gvpk` archives.
/// Natively built by walking the directory; on the web read from `<root>/index.json`
/// (written by [`build_root_index`] / `cargo xtask web`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RootListing {
    #[serde(default)]
    pub packages: Vec<ListedDir>,
    /// Archive file names relative to the root (e.g. `"bigmod.gvpk"`).
    #[serde(default)]
    pub archives: Vec<String>,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ListedDir {
    /// Folder name = package id.
    pub dir: String,
    #[serde(default)]
    pub files: Vec<ListedFile>,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ListedFile {
    /// Package-relative, forward slashes, no leading '/' (`"scenes/a.scene.json"`).
    pub path: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stamp: Option<FileStamp>,
}

impl RootListing {
    /// Parse `<root>/index.json`: `{"packages":[{"dir":"core","files":[{"path":"a.txt","size":3}]}],
    /// "archives":["x.gvpk"]}` (file entries may also be plain strings).
    pub fn from_index_json(bytes: &[u8]) -> Result<RootListing, String> {
        let v: serde_json::Value = serde_json::from_slice(bytes).map_err(|e| format!("index.json: {e}"))?;
        let mut out = RootListing::default();
        for p in v["packages"].as_array().into_iter().flatten() {
            let dir = p["dir"].as_str().ok_or("index.json: package entry without 'dir'")?.to_string();
            let mut files = Vec::new();
            for f in p["files"].as_array().into_iter().flatten() {
                files.push(match f {
                    serde_json::Value::String(s) => ListedFile { path: s.clone(), size: 0, stamp: None },
                    o => serde_json::from_value(o.clone()).map_err(|e| format!("index.json: bad file entry in '{dir}': {e}"))?,
                });
            }
            out.packages.push(ListedDir { dir, files });
        }
        for a in v["archives"].as_array().into_iter().flatten() {
            out.archives.push(a.as_str().ok_or("index.json: archives must be strings")?.to_string());
        }
        Ok(out)
    }
}

/// The IO primitive. Implementations must deliver exactly one completion per submitted id
/// (unless cancelled; a cancelled id may or may not complete with `IoError::Cancelled`).
pub trait IoBackend {
    fn name(&self) -> &'static str;
    fn submit(&mut self, id: IoId, req: IoRequest);
    fn cancel(&mut self, id: IoId);
    /// Append finished requests to `out`. Called once per frame (main thread).
    fn poll(&mut self, out: &mut Vec<IoCompletion>);
    /// Whether `read_now` / `list_root` / `stamp` work (blocking file access).
    fn is_sync(&self) -> bool;
    /// Whether `IoRequest::decode` is honoured on a worker thread.
    fn decodes_off_thread(&self) -> bool {
        false
    }
    /// Suggested max requests in flight.
    fn default_max_in_flight(&self) -> usize {
        8
    }
    fn read_now(&mut self, location: &str, range: Option<(u64, u64)>) -> Result<Vec<u8>, IoError> {
        let _ = (location, range);
        Err(IoError::Unsupported(format!("{} cannot read synchronously", self.name())))
    }
    fn list_root(&mut self, root: &str) -> Option<Result<RootListing, String>> {
        let _ = root;
        None
    }
    fn stamp(&self, location: &str) -> Option<FileStamp> {
        let _ = location;
        None
    }
}

// ------------------------------------------------------------------------------------ std::fs helpers

/// Recursively list files under `dir` (sorted, skipping names that start with '.'), as
/// `(relative path with '/', metadata)`.
pub fn walk_files(dir: &Path, prefix: &str, out: &mut Vec<(String, std::fs::Metadata)>) -> std::io::Result<()> {
    let mut items: Vec<_> = std::fs::read_dir(dir)?.filter_map(Result::ok).collect();
    items.sort_by_key(|e| e.file_name());
    for e in items {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let rel = if prefix.is_empty() { name.clone() } else { format!("{prefix}/{name}") };
        let meta = e.metadata()?;
        if meta.is_dir() {
            walk_files(&e.path(), &rel, out)?;
        } else if meta.is_file() {
            out.push((rel, meta));
        }
    }
    Ok(())
}

fn meta_stamp(m: &std::fs::Metadata) -> FileStamp {
    let mtime_ns = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos() as u64);
    FileStamp { mtime_ns, size: m.len() }
}

pub fn fs_stamp(location: &str) -> Option<FileStamp> {
    std::fs::metadata(location).ok().filter(|m| m.is_file()).map(|m| meta_stamp(&m))
}

/// Whether every segment of a package-relative path (`"/a/b.txt"`) is one the mount walk lists:
/// none empty, none starting with '.' (hidden files and folders are never package content).
pub fn visible_rel_path(rel: &str) -> bool {
    rel.trim_start_matches('/').split('/').all(|s| !s.is_empty() && !s.starts_with('.'))
}

/// Stamp of `dir` + `rel` only if [`walk_files`] would list it: visible segments, no symlinked
/// component below `dir` (links could point outside the package folder) and a regular file at
/// the end. Picks up files created after mounting without widening what a package exposes.
pub fn fs_plain_file(dir: &str, rel: &str) -> Option<FileStamp> {
    if !visible_rel_path(rel) {
        return None;
    }
    let segs: Vec<&str> = rel.trim_start_matches('/').split('/').collect();
    let mut cur = PathBuf::from(dir);
    for (i, s) in segs.iter().enumerate() {
        cur.push(s);
        let m = std::fs::symlink_metadata(&cur).ok()?;
        let last = i + 1 == segs.len();
        if m.file_type().is_symlink() || (last && !m.is_file()) || (!last && !m.is_dir()) {
            return None;
        }
        if last {
            return Some(meta_stamp(&m));
        }
    }
    None
}

/// Check that writing `dir` + `rel` stays inside `dir`: visible segments, and no folder on the
/// way that already exists is a symlink (or not a folder). Missing folders are fine (they get
/// created as real folders). Returns a message naming the offending component.
pub fn fs_check_write_target(dir: &str, rel: &str) -> Result<(), String> {
    if !visible_rel_path(rel) {
        return Err(format!("'{rel}' has a hidden ('.'-prefixed) or empty segment"));
    }
    let segs: Vec<&str> = rel.trim_start_matches('/').split('/').collect();
    let mut cur = PathBuf::from(dir);
    for (i, s) in segs.iter().enumerate() {
        cur.push(s);
        let last = i + 1 == segs.len();
        match std::fs::symlink_metadata(&cur) {
            Ok(m) if m.file_type().is_symlink() && !last => {
                return Err(format!("{} is a symlink (writes never follow links out of the package folder)", cur.display()));
            }
            Ok(m) if !last && !m.is_dir() => return Err(format!("{} is not a folder", cur.display())),
            Ok(m) if last && m.is_dir() => return Err(format!("{} is a folder", cur.display())),
            Ok(_) => {}
            Err(_) => return Ok(()), // the rest does not exist yet
        }
    }
    Ok(())
}

/// Walk a package root: folders containing `package.toml` and `*.gvpk` files.
pub fn fs_list_root(root: &str) -> Result<RootListing, String> {
    let rd = std::fs::read_dir(root).map_err(|e| format!("package root '{root}' cannot be read: {e}"))?;
    let mut items: Vec<_> = rd.filter_map(Result::ok).collect();
    items.sort_by_key(|e| e.file_name());
    let mut out = RootListing::default();
    for e in items {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let path = e.path();
        if path.is_dir() && path.join("package.toml").is_file() {
            let mut files = Vec::new();
            walk_files(&path, "", &mut files).map_err(|err| format!("cannot list {}: {err}", path.display()))?;
            let files = files.into_iter().map(|(p, m)| ListedFile { path: p, size: m.len(), stamp: Some(meta_stamp(&m)) }).collect();
            out.packages.push(ListedDir { dir: name, files });
        } else if path.is_file() && name.ends_with(".gvpk") {
            out.archives.push(name);
        }
    }
    Ok(out)
}

/// Build the `index.json` a web server needs next to a package root (the browser cannot list
/// directories). Tools (`cargo xtask web`) write it to `<root>/index.json`.
pub fn build_root_index(root: &Path) -> Result<String, String> {
    let mut l = fs_list_root(&root.to_string_lossy())?;
    for p in &mut l.packages {
        for f in &mut p.files {
            f.stamp = None;
        }
    }
    serde_json::to_string_pretty(&serde_json::json!({"format": 1, "packages": l.packages, "archives": l.archives}))
        .map_err(|e| e.to_string())
}

/// Blocking read of a whole file or a range, with optional hash check.
pub fn fs_read(location: &str, range: Option<(u64, u64)>, expect_hash: Option<u64>) -> Result<Vec<u8>, IoError> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(location).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => IoError::NotFound(location.to_string()),
        _ => IoError::Other(format!("open {location}: {e}")),
    })?;
    let mut buf = Vec::new();
    let r = match range {
        None => f.read_to_end(&mut buf).map(|_| ()),
        Some((o, l)) => {
            // The range comes from archive headers/indices: check it against the real file
            // length before allocating anything (a corrupt header must not size a 4 GiB buffer,
            // and `as usize` would wrap on wasm32).
            let file_len = f.metadata().map_err(|e| IoError::Other(format!("stat {location}: {e}")))?.len();
            let end = o.checked_add(l).filter(|&e| e <= file_len);
            if end.is_none() || usize::try_from(l).is_err() {
                return Err(IoError::Other(format!(
                    "read {location}: range {o}+{l} lies beyond the end of the {file_len}-byte file (truncated or corrupt archive; re-pack it)"
                )));
            }
            f.seek(SeekFrom::Start(o)).and_then(|_| (&mut f).take(l).read_to_end(&mut buf)).and_then(|n| {
                if n as u64 == l {
                    Ok(())
                } else {
                    Err(std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "failed to fill whole buffer"))
                }
            })
        }
    };
    r.map_err(|e| IoError::Other(format!("read {location}: {e}")))?;
    check_hash(location, &buf, expect_hash)?;
    Ok(buf)
}

/// Inflate what was read for `req` when it is a compressed archive entry (hash already checked).
pub fn inflate_read(location: &str, bytes: Vec<u8>, inflate: Option<u64>) -> Result<Vec<u8>, IoError> {
    if inflate.is_none() {
        return Ok(bytes);
    }
    crate::gvpk::unpack(bytes, None, inflate).map_err(|e| IoError::Other(format!("read {location}: {e}")))
}

/// [`fs_read`] + [`inflate_read`]: the file bytes and how many bytes came from storage.
fn read_req(req: &IoRequest) -> (Result<Vec<u8>, IoError>, usize) {
    match fs_read(&req.location, req.range, req.expect_hash) {
        Ok(b) => {
            let n = b.len();
            (inflate_read(&req.location, b, req.inflate), n)
        }
        Err(e) => (Err(e), 0),
    }
}

fn check_hash(location: &str, buf: &[u8], expect: Option<u64>) -> Result<(), IoError> {
    match expect {
        Some(h) if fnv1a(buf) != h => {
            Err(IoError::Other(format!("hash mismatch reading {location} (corrupt or modified archive; re-pack it)")))
        }
        _ => Ok(()),
    }
}

fn stamp_for(req: &IoRequest) -> Option<FileStamp> {
    if req.range.is_none() { fs_stamp(&req.location) } else { None }
}

// ------------------------------------------------------------------------------------ sync backend

/// Reads inside `poll` (main thread). The wasm default: works with emscripten MEMFS, NODERAWFS
/// (node tests) and files preloaded into the virtual FS. Also handy natively for tests that want
/// one-poll completion.
#[derive(Default)]
pub struct SyncBackend {
    queue: VecDeque<(IoId, IoRequest)>,
}
impl SyncBackend {
    pub fn new() -> Self {
        Self::default()
    }
}
impl IoBackend for SyncBackend {
    fn name(&self) -> &'static str {
        "sync"
    }
    fn submit(&mut self, id: IoId, req: IoRequest) {
        self.queue.push_back((id, req));
    }
    fn cancel(&mut self, id: IoId) {
        self.queue.retain(|(i, _)| *i != id);
    }
    fn poll(&mut self, out: &mut Vec<IoCompletion>) {
        while let Some((id, req)) = self.queue.pop_front() {
            let (r, bytes_read) = read_req(&req);
            out.push(IoCompletion { id, stamp: stamp_for(&req), bytes_read, result: r.map(IoPayload::Raw) });
        }
    }
    fn is_sync(&self) -> bool {
        true
    }
    fn read_now(&mut self, location: &str, range: Option<(u64, u64)>) -> Result<Vec<u8>, IoError> {
        fs_read(location, range, None)
    }
    fn list_root(&mut self, root: &str) -> Option<Result<RootListing, String>> {
        Some(fs_list_root(root))
    }
    fn stamp(&self, location: &str) -> Option<FileStamp> {
        fs_stamp(location)
    }
}

// ------------------------------------------------------------------------------------ native thread pool

#[cfg(not(target_os = "emscripten"))]
pub use pool::ThreadPoolBackend;

#[cfg(not(target_os = "emscripten"))]
mod pool {
    use super::*;
    use std::sync::{
        Arc, Mutex,
        mpsc::{Receiver, Sender, channel},
    };

    type Job = (IoId, IoRequest);

    /// Native: N worker threads read (and decode) in parallel; results come back over a channel.
    pub struct ThreadPoolBackend {
        tx: Option<Sender<Job>>,
        rx: Receiver<IoCompletion>,
        workers: Vec<std::thread::JoinHandle<()>>,
        cancelled: Arc<Mutex<std::collections::BTreeSet<IoId>>>,
        /// Completions produced inline when no worker thread could be spawned.
        inline_done: Vec<IoCompletion>,
    }

    impl ThreadPoolBackend {
        pub fn new(threads: usize) -> Self {
            let (tx, job_rx) = channel::<Job>();
            let (done_tx, rx) = channel::<IoCompletion>();
            let job_rx = Arc::new(Mutex::new(job_rx));
            let cancelled: Arc<Mutex<std::collections::BTreeSet<IoId>>> = Arc::default();
            let workers = (0..threads.max(1))
                .filter_map(|i| {
                    let job_rx = job_rx.clone();
                    let done_tx = done_tx.clone();
                    let cancelled = cancelled.clone();
                    std::thread::Builder::new()
                        .name(format!("gv-io-{i}"))
                        .spawn(move || {
                            loop {
                                let job = match job_rx.lock() {
                                    Ok(rx) => rx.recv(),
                                    Err(_) => break,
                                };
                                let Ok((id, req)) = job else { break };
                                if cancelled.lock().map(|mut c| c.remove(&id)).unwrap_or(false) {
                                    let _ = done_tx.send(IoCompletion { id, result: Err(IoError::Cancelled), bytes_read: 0, stamp: None });
                                    continue;
                                }
                                let stamp = stamp_for(&req);
                                let (r, bytes_read) = read_req(&req);
                                let result = r.map(|bytes| match req.decode {
                                    Some(kind) => IoPayload::Decoded(crate::decode::decode_guarded(kind, bytes)),
                                    None => IoPayload::Raw(bytes),
                                });
                                if done_tx.send(IoCompletion { id, result, bytes_read, stamp }).is_err() {
                                    break;
                                }
                            }
                        })
                        .map_err(|e| log::error!(target: "assets", "cannot spawn IO worker: {e}"))
                        .ok()
                })
                .collect();
            ThreadPoolBackend { tx: Some(tx), rx, workers, cancelled, inline_done: Vec::new() }
        }
        /// `min(4, cores - 1)`, at least 1.
        pub fn default_threads() -> usize {
            std::thread::available_parallelism().map_or(2, |n| n.get().saturating_sub(1)).clamp(1, 4)
        }
    }

    impl IoBackend for ThreadPoolBackend {
        fn name(&self) -> &'static str {
            "threads"
        }
        fn submit(&mut self, id: IoId, req: IoRequest) {
            if self.workers.is_empty() {
                // No threads (spawn failed): degrade to inline reads so loads still complete.
                let (r, bytes_read) = read_req(&req);
                let stamp = stamp_for(&req);
                let result = r.map(|b| match req.decode {
                    Some(k) => IoPayload::Decoded(crate::decode::decode_guarded(k, b)),
                    None => IoPayload::Raw(b),
                });
                self.inline_done.push(IoCompletion { id, result, bytes_read, stamp });
                return;
            }
            if let Some(tx) = &self.tx {
                let _ = tx.send((id, req));
            }
        }
        fn cancel(&mut self, id: IoId) {
            if let Ok(mut c) = self.cancelled.lock() {
                c.insert(id);
            }
        }
        fn poll(&mut self, out: &mut Vec<IoCompletion>) {
            out.append(&mut self.inline_done);
            out.extend(self.rx.try_iter());
        }
        fn is_sync(&self) -> bool {
            true
        }
        fn decodes_off_thread(&self) -> bool {
            true
        }
        fn read_now(&mut self, location: &str, range: Option<(u64, u64)>) -> Result<Vec<u8>, IoError> {
            fs_read(location, range, None)
        }
        fn list_root(&mut self, root: &str) -> Option<Result<RootListing, String>> {
            Some(fs_list_root(root))
        }
        fn stamp(&self, location: &str) -> Option<FileStamp> {
            fs_stamp(location)
        }
    }

    impl Drop for ThreadPoolBackend {
        fn drop(&mut self) {
            self.tx.take();
            for w in self.workers.drain(..) {
                let _ = w.join();
            }
        }
    }
}

/// The platform default: native thread pool, or the sync backend on wasm.
pub fn default_backend() -> Box<dyn IoBackend> {
    #[cfg(not(target_os = "emscripten"))]
    {
        Box::new(ThreadPoolBackend::new(ThreadPoolBackend::default_threads()))
    }
    #[cfg(target_os = "emscripten")]
    {
        Box::new(SyncBackend::new())
    }
}

// ------------------------------------------------------------------------------------ web fetch

#[cfg(target_os = "emscripten")]
pub use web::web_fetch_backend;

/// URL the fetch backend requests for `location` (a file-system style path such as
/// `"packages/game/data/a#b.txt"`): every byte outside the URL-unreserved set and `/` is
/// percent-encoded, so `#`, `?`, `%` and spaces in file names reach the server as part of the
/// path instead of starting a fragment or query (or being decoded into another name). A
/// location that already is a URL (`"https://..."`) is used verbatim; `base` is prefixed as is.
pub fn web_url(base: &str, location: &str) -> String {
    if location.contains("://") {
        return location.to_string();
    }
    let mut enc = String::with_capacity(location.len());
    for &b in location.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~' | b'/') {
            enc.push(b as char);
        } else {
            enc.push_str(&format!("%{b:02X}"));
        }
    }
    if base.is_empty() { enc } else { format!("{}/{}", base.trim_end_matches('/'), enc.trim_start_matches('/')) }
}

/// Browser async IO via `js/gv_io.js` (fetch + HTTP Range + AbortController). Opt-in: only
/// binaries that call [`web_fetch_backend`] import the JS functions, so they must link
/// `--js-library=<repo>/crates/gv_assets/js/gv_io.js`. Under node the JS library reads through
/// emscripten's FS (MEMFS / NODERAWFS) synchronously, which is how the wasm tests exercise it.
#[cfg(target_os = "emscripten")]
mod web {
    use super::*;
    use std::{cell::RefCell, collections::BTreeMap};

    unsafe extern "C" {
        fn gv_io_fetch_start(id: f64, url: *const u8, url_len: usize, offset: f64, len: f64);
        fn gv_io_fetch_cancel(id: f64);
    }

    struct Done {
        id: IoId,
        status: i32,
        bytes: Vec<u8>,
    }

    thread_local! {
        static BUFFERS: RefCell<BTreeMap<IoId, Vec<u8>>> = const { RefCell::new(BTreeMap::new()) };
        static DONE: RefCell<Vec<Done>> = const { RefCell::new(Vec::new()) };
    }

    /// Called from JS: allocate a Rust-owned buffer for a response body.
    #[unsafe(no_mangle)]
    pub extern "C" fn gv_io_alloc(id: f64, len: usize) -> *mut u8 {
        BUFFERS.with(|m| {
            let mut v = vec![0u8; len];
            let p = v.as_mut_ptr();
            m.borrow_mut().insert(id as IoId, v);
            p
        })
    }

    /// Called from JS when a request finished: HTTP status, 0 = local FS read ok, -1 network
    /// error, -2 aborted, -3 local FS error (not found).
    #[unsafe(no_mangle)]
    pub extern "C" fn gv_io_done(id: f64, status: i32, len: usize) {
        let id = id as IoId;
        let mut bytes = BUFFERS.with(|m| m.borrow_mut().remove(&id)).unwrap_or_default();
        bytes.truncate(len);
        DONE.with(|d| d.borrow_mut().push(Done { id, status, bytes }));
    }

    pub struct WebFetchBackend {
        base: String,
        pending: BTreeMap<IoId, IoRequest>,
    }

    /// Browser fetch backend. `base_url` is prefixed to every location (`""` = relative to the
    /// page, e.g. `packages/core/scenes/a.scene.json`).
    pub fn web_fetch_backend(base_url: &str) -> Box<dyn IoBackend> {
        Box::new(WebFetchBackend { base: base_url.to_string(), pending: BTreeMap::new() })
    }

    impl IoBackend for WebFetchBackend {
        fn name(&self) -> &'static str {
            "web_fetch"
        }
        fn submit(&mut self, id: IoId, req: IoRequest) {
            let url = web_url(&self.base, &req.location);
            let (off, len) = match req.range {
                // An empty range (an empty archive entry) needs no request at all; HTTP cannot
                // express it ("bytes=O-(O-1)" is invalid and answered with 416).
                Some((_, 0)) => {
                    self.pending.insert(id, req);
                    DONE.with(|d| d.borrow_mut().push(Done { id, status: 0, bytes: Vec::new() }));
                    return;
                }
                Some((o, l)) => (o as f64, l as f64),
                None => (0.0, -1.0),
            };
            self.pending.insert(id, req);
            // SAFETY: plain JS import; the URL slice outlives the call (JS copies it).
            unsafe { gv_io_fetch_start(id as f64, url.as_ptr(), url.len(), off, len) };
        }
        fn cancel(&mut self, id: IoId) {
            if self.pending.remove(&id).is_some() {
                // SAFETY: plain JS import.
                unsafe { gv_io_fetch_cancel(id as f64) };
            }
        }
        fn poll(&mut self, out: &mut Vec<IoCompletion>) {
            let done = DONE.with(|d| std::mem::take(&mut *d.borrow_mut()));
            for d in done {
                let Some(req) = self.pending.remove(&d.id) else { continue };
                let result = match d.status {
                    0 | 200 | 206 => check_hash(&req.location, &d.bytes, req.expect_hash)
                        .and_then(|_| inflate_read(&req.location, d.bytes, req.inflate))
                        .map(IoPayload::Raw),
                    404 | -3 => Err(IoError::NotFound(req.location.clone())),
                    -2 => Err(IoError::Cancelled),
                    -1 => Err(IoError::Other(format!("network error fetching {}", req.location))),
                    s => Err(IoError::Http(s, req.location.clone())),
                };
                let bytes_read = match &result {
                    Ok(IoPayload::Raw(b)) => b.len(),
                    _ => 0,
                };
                out.push(IoCompletion { id: d.id, result, bytes_read, stamp: None });
            }
        }
        fn is_sync(&self) -> bool {
            false
        }
        fn default_max_in_flight(&self) -> usize {
            6
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// assets-16 / security-12: file names with URL-special characters are encoded into the path.
    #[test]
    fn web_urls_percent_encode_file_names() {
        assert_eq!(web_url("", "packages/game/data/a.txt"), "packages/game/data/a.txt");
        assert_eq!(web_url("", "packages/game/a#b?c%d e.txt"), "packages/game/a%23b%3Fc%25d%20e.txt");
        assert_eq!(web_url("", "p/caf\u{e9}.txt"), "p/caf%C3%A9.txt");
        assert_eq!(web_url("https://cdn.example/x/", "/packages/a b.txt"), "https://cdn.example/x/packages/a%20b.txt");
        assert_eq!(web_url("base", "https://other/a b"), "https://other/a b", "absolute URLs are used verbatim");
        assert_eq!(web_url("", "/abs/index.json"), "/abs/index.json");
    }
}
