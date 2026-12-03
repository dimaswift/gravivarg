//! Native transport: a sync tungstenite client on ONE background I/O thread that dials out to
//! the bridge and reconnects with exponential backoff. The App is never touched here; whole
//! text messages cross to the main thread through channels.
//!
//! The socket is non-blocking and the thread sleeps in `poll(2)` on the socket plus a wake
//! socket that the main thread pokes after queueing a message, so replies leave immediately
//! and an idle link costs no CPU (one wakeup per second for housekeeping).
//!
//! `Target::Auto` re-reads `.gravivarg/bridge.json` (cwd and ancestors) before every connection
//! attempt, so an engine started with `--control=auto` attaches to whichever gv-mcp is running
//! and re-attaches after gv-mcp restarts on a new port with a new token.
use crate::{
    link::{Inbound, Link, LinkState},
    protocol::{self, ControlUrl},
};
use std::{
    io::ErrorKind,
    net::{TcpStream, ToSocketAddrs},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        mpsc::{Receiver, RecvTimeoutError, Sender, channel},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};
use tungstenite::{Message, WebSocket};

/// Where to connect.
#[derive(Clone, Debug)]
pub enum Target {
    Fixed {
        url: ControlUrl,
        token: Option<String>,
    },
    /// Discover url + token from `.gravivarg/bridge.json` before each attempt.
    Auto,
}

impl Target {
    fn describe(&self) -> String {
        match self {
            Target::Fixed { url, token } => ControlUrl::parse(&url.with_token(token.as_deref())).map(|u| u.redacted()).unwrap_or_default(),
            Target::Auto => format!("auto ({})", protocol::BRIDGE_FILE),
        }
    }
    /// (url for logs, full url with token)
    fn resolve(&self) -> Result<(String, String), String> {
        let (url, token) = match self {
            Target::Fixed { url, token } => (url.clone(), token.clone()),
            Target::Auto => {
                let cwd = std::env::current_dir().map_err(|e| format!("no current dir: {e}"))?;
                let path = protocol::find_bridge_file(&cwd)
                    .ok_or_else(|| format!("waiting for gv-mcp: no {} in {} or its parents", protocol::BRIDGE_FILE, cwd.display()))?;
                let bf = protocol::read_bridge_file(&path)?;
                (ControlUrl::parse(&bf.engine_url())?, Some(bf.token))
            }
        };
        if !url.is_loopback() {
            return Err(format!("refusing to dial non-loopback control host '{}' (the control plane is local-only)", url.host));
        }
        let full = url.with_token(token.as_deref());
        Ok((ControlUrl::parse(&full).map(|u| u.redacted()).unwrap_or_default(), full))
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Backoff {
    pub min: Duration,
    pub max: Duration,
}

struct Shared {
    connected: AtomicBool,
    generation: AtomicU64,
    queued: AtomicUsize,
    stop: AtomicBool,
    orphaned: AtomicBool,
}

pub struct WsLink {
    shared: Arc<Shared>,
    in_rx: Receiver<Inbound>,
    out_tx: Sender<Inbound>,
    waker: Waker,
    thread: Option<JoinHandle<()>>,
    target: String,
}

impl WsLink {
    pub fn spawn(target: Target, backoff: Backoff) -> std::io::Result<WsLink> {
        let (in_tx, in_rx) = channel::<Inbound>();
        let (out_tx, out_rx) = channel::<Inbound>();
        let shared = Arc::new(Shared {
            connected: AtomicBool::new(false),
            generation: AtomicU64::new(0),
            queued: AtomicUsize::new(0),
            stop: AtomicBool::new(false),
            orphaned: AtomicBool::new(false),
        });
        let (waker, sleeper) = wake_pair()?;
        let desc = target.describe();
        let sh = shared.clone();
        let url_parent = match &target {
            Target::Fixed { url, .. } => url.parent_pid(),
            Target::Auto => None,
        };
        let parent = launcher_pid(url_parent);
        let thread = std::thread::Builder::new()
            .name("gv-control-io".into())
            .spawn(move || IoThread { target, backoff, shared: sh, in_tx, out_rx, sleeper, generation: 0, parent }.run())?;
        Ok(WsLink { shared, in_rx, out_tx, waker, thread: Some(thread), target: desc })
    }

    fn took(&self, m: Option<Inbound>) -> Option<Inbound> {
        if m.is_some() {
            self.shared.queued.fetch_sub(1, Ordering::AcqRel);
        }
        m
    }
}

impl Link for WsLink {
    fn state(&self) -> LinkState {
        LinkState {
            connected: self.shared.connected.load(Ordering::Acquire),
            generation: self.shared.generation.load(Ordering::Acquire),
            orphaned: self.shared.orphaned.load(Ordering::Acquire),
        }
    }
    fn try_recv(&mut self) -> Option<Inbound> {
        let m = self.in_rx.try_recv().ok();
        self.took(m)
    }
    fn wait(&mut self, timeout: Duration) -> Option<Inbound> {
        let m = match self.in_rx.recv_timeout(timeout) {
            Ok(m) => Some(m),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => {
                // I/O thread is gone (only after shutdown); behave like a sleep.
                std::thread::sleep(timeout);
                None
            }
        };
        self.took(m)
    }
    fn send(&mut self, generation: u64, msg: String) {
        if self.out_tx.send((generation, msg)).is_ok() {
            self.waker.wake();
        }
    }
    fn queued(&self) -> usize {
        self.shared.queued.load(Ordering::Acquire)
    }
    fn target(&self) -> String {
        self.target.clone()
    }
    fn shutdown(&mut self, timeout: Duration) {
        self.shared.stop.store(true, Ordering::Release);
        self.waker.wake();
        if let Some(t) = self.thread.take() {
            let deadline = Instant::now() + timeout;
            while !t.is_finished() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(1));
            }
            if t.is_finished() {
                let _ = t.join();
            }
        }
    }
}

impl Drop for WsLink {
    fn drop(&mut self) {
        self.shutdown(Duration::from_millis(300));
    }
}

// ------------------------------------------------------------------------------------ I/O thread

struct IoThread {
    target: Target,
    backoff: Backoff,
    shared: Arc<Shared>,
    in_tx: Sender<Inbound>,
    out_rx: Receiver<Inbound>,
    sleeper: Sleeper,
    generation: u64,
    /// `GV_CONTROL_PARENT_PID` when it is really our parent (gv-mcp launched us directly).
    parent: Option<u32>,
}

enum End {
    /// Connection lost; reconnect.
    Lost(String),
    /// Shutdown requested or the engine dropped the link.
    Stop,
}

impl IoThread {
    fn stopping(&self) -> bool {
        self.shared.stop.load(Ordering::Acquire)
    }

    fn run(mut self) {
        let mut delay = self.backoff.min;
        let mut last_problem = String::new();
        while !self.stopping() {
            let attempt = self.target.resolve().and_then(|(shown, full)| connect(&full).map(|ws| (shown, ws)));
            match attempt {
                Ok((shown, ws)) => {
                    // Outbound queued for previous connections is stale.
                    while self.out_rx.try_recv().is_ok() {}
                    self.generation = self.shared.generation.load(Ordering::Acquire) + 1;
                    self.shared.generation.store(self.generation, Ordering::Release);
                    self.shared.connected.store(true, Ordering::Release);
                    log::info!(target: "control", "connected to bridge {shown}");
                    last_problem.clear();
                    delay = self.backoff.min;
                    let end = self.serve(ws);
                    self.shared.connected.store(false, Ordering::Release);
                    match end {
                        End::Stop => return,
                        End::Lost(why) => log::info!(target: "control", "bridge connection lost ({why}); reconnecting"),
                    }
                }
                Err(problem) => {
                    if self.parent.is_some_and(|p| current_parent() != Some(p)) {
                        log::warn!(target: "control", "the process that launched this engine (gv-mcp) is gone; asking the driver to quit");
                        self.shared.orphaned.store(true, Ordering::Release);
                        return;
                    }
                    if problem != last_problem {
                        // Log each distinct problem once, not every retry.
                        log::info!(target: "control", "not connected: {problem} (retrying every <= {} ms)", self.backoff.max.as_millis());
                        last_problem = problem;
                    }
                }
            }
            self.sleeper.sleep(delay);
            delay = (delay * 2).min(self.backoff.max);
        }
    }

    fn serve(&mut self, mut ws: WebSocket<TcpStream>) -> End {
        loop {
            let stopping = self.stopping();
            // 1. outbound for this connection
            loop {
                match self.out_rx.try_recv() {
                    Ok((g, m)) if g == self.generation => match ws.write(Message::text(m)) {
                        Ok(()) => {}
                        Err(tungstenite::Error::Io(e)) if e.kind() == ErrorKind::WouldBlock => {} // buffered
                        Err(e) => return End::Lost(format!("write: {e}")),
                    },
                    Ok(_) => {} // stale generation
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => return self.close(ws),
                }
            }
            if stopping {
                return self.close(ws);
            }
            let want_write = match ws.flush() {
                Ok(()) => false,
                Err(tungstenite::Error::Io(e)) if e.kind() == ErrorKind::WouldBlock => true,
                Err(e) => return End::Lost(format!("flush: {e}")),
            };
            // 2. inbound until the socket would block
            loop {
                match ws.read() {
                    Ok(Message::Text(t)) => {
                        self.shared.queued.fetch_add(1, Ordering::AcqRel);
                        if self.in_tx.send((self.generation, t.as_str().to_owned())).is_err() {
                            self.shared.queued.fetch_sub(1, Ordering::AcqRel);
                            return self.close(ws);
                        }
                    }
                    Ok(Message::Close(_)) => {
                        let _ = ws.flush();
                        return End::Lost("closed by bridge".into());
                    }
                    Ok(_) => {}
                    Err(tungstenite::Error::Io(e)) if e.kind() == ErrorKind::WouldBlock => break,
                    Err(tungstenite::Error::ConnectionClosed | tungstenite::Error::AlreadyClosed) => return End::Lost("closed".into()),
                    Err(e) => return End::Lost(format!("read: {e}")),
                }
            }
            // 3. sleep until readable / writable / woken (1 s housekeeping timeout)
            self.sleeper.wait_socket(&ws, want_write, Duration::from_secs(1));
        }
    }

    /// Flush what is queued (bounded), send a close frame and stop.
    fn close(&mut self, mut ws: WebSocket<TcpStream>) -> End {
        while let Ok((g, m)) = self.out_rx.try_recv() {
            if g == self.generation {
                let _ = ws.write(Message::text(m));
            }
        }
        let _ = ws.close(None);
        let deadline = Instant::now() + Duration::from_millis(250);
        loop {
            match ws.flush() {
                Err(tungstenite::Error::Io(e)) if e.kind() == ErrorKind::WouldBlock && Instant::now() < deadline => {
                    self.sleeper.wait_socket(&ws, true, Duration::from_millis(10));
                }
                _ => break,
            }
        }
        End::Stop
    }
}

/// `GV_CONTROL_PARENT_PID` (set by gv-mcp for engines it launches; else the control URL's
/// `?parent_pid=`), honoured only when that process is our actual parent right now: `cargo run`
/// execs the engine on Unix, so the parent is gv-mcp itself. If it dies we are re-parented, the
/// bridge (and its token) is gone for good, and the engine should exit instead of retrying forever.
fn launcher_pid(from_url: Option<u32>) -> Option<u32> {
    let env = std::env::var("GV_CONTROL_PARENT_PID").ok().and_then(|v| v.trim().parse().ok());
    let want: u32 = env.or(from_url)?;
    (current_parent() == Some(want)).then_some(want)
}

#[cfg(unix)]
fn current_parent() -> Option<u32> {
    // SAFETY: getppid has no preconditions and cannot fail.
    Some(unsafe { libc::getppid() } as u32)
}

#[cfg(not(unix))]
fn current_parent() -> Option<u32> {
    None
}

/// Blocking connect + handshake with short timeouts, then switch to non-blocking.
fn connect(full_url: &str) -> Result<WebSocket<TcpStream>, String> {
    let url = ControlUrl::parse(full_url)?;
    let host = url.host.trim_start_matches('[').trim_end_matches(']').to_string();
    let addrs: Vec<_> =
        (host.as_str(), url.port).to_socket_addrs().map_err(|e| format!("cannot resolve {}: {e}", url.host_port()))?.collect();
    let mut last = format!("no address for {}", url.host_port());
    let mut stream = None;
    for a in addrs {
        match TcpStream::connect_timeout(&a, Duration::from_secs(1)) {
            Ok(s) => {
                stream = Some(s);
                break;
            }
            Err(e) => last = format!("bridge not reachable at {}: {e}", url.host_port()),
        }
    }
    let stream = stream.ok_or(last)?;
    let _ = stream.set_nodelay(true);
    stream.set_read_timeout(Some(Duration::from_secs(3))).map_err(|e| e.to_string())?;
    stream.set_write_timeout(Some(Duration::from_secs(3))).map_err(|e| e.to_string())?;
    // The same message limit as the bridge (tungstenite's default 16 MiB frames would reset the
    // link on a big request).
    let cfg = tungstenite::protocol::WebSocketConfig::default()
        .max_message_size(Some(protocol::MAX_MESSAGE_BYTES))
        .max_frame_size(Some(protocol::MAX_MESSAGE_BYTES));
    let (ws, _resp) = tungstenite::client::client_with_config(full_url, stream, Some(cfg)).map_err(|e| match e {
        tungstenite::HandshakeError::Failure(tungstenite::Error::Http(resp)) => {
            let body = resp.body().as_deref().map(|b| String::from_utf8_lossy(b).into_owned()).unwrap_or_default();
            format!("bridge rejected the connection: HTTP {} {}", resp.status().as_u16(), body.trim())
        }
        other => format!("WebSocket handshake failed: {other}"),
    })?;
    ws.get_ref().set_read_timeout(None).map_err(|e| e.to_string())?;
    ws.get_ref().set_write_timeout(None).map_err(|e| e.to_string())?;
    ws.get_ref().set_nonblocking(true).map_err(|e| e.to_string())?;
    Ok(ws)
}

// ------------------------------------------------------------------------------------ waking

#[cfg(unix)]
use unix_wake::{Sleeper, Waker, wake_pair};

#[cfg(unix)]
mod unix_wake {
    use std::{
        io::{Read, Write},
        net::TcpStream,
        os::{fd::AsRawFd, unix::net::UnixStream},
        time::Duration,
    };
    use tungstenite::WebSocket;

    pub struct Waker(UnixStream);
    pub struct Sleeper(UnixStream);

    pub fn wake_pair() -> std::io::Result<(Waker, Sleeper)> {
        let (a, b) = UnixStream::pair()?;
        a.set_nonblocking(true)?;
        b.set_nonblocking(true)?;
        Ok((Waker(a), Sleeper(b)))
    }

    impl Waker {
        pub fn wake(&self) {
            // A full buffer already means "woken"; errors are irrelevant.
            let _ = (&self.0).write(&[1]);
        }
    }

    impl Sleeper {
        fn drain(&self) {
            let mut buf = [0u8; 256];
            while matches!((&self.0).read(&mut buf), Ok(n) if n > 0) {}
        }
        fn poll(&self, sock: Option<(i32, bool)>, timeout: Duration) {
            let mut fds =
                [libc::pollfd { fd: self.0.as_raw_fd(), events: libc::POLLIN, revents: 0 }, libc::pollfd { fd: -1, events: 0, revents: 0 }];
            let mut n = 1;
            if let Some((fd, want_write)) = sock {
                fds[1] = libc::pollfd { fd, events: libc::POLLIN | if want_write { libc::POLLOUT } else { 0 }, revents: 0 };
                n = 2;
            }
            let ms = timeout.as_millis().min(i32::MAX as u128) as i32;
            // SAFETY: `fds` is a valid array of `n` pollfd structs for the duration of the call.
            unsafe { libc::poll(fds.as_mut_ptr(), n, ms) };
            self.drain();
        }
        /// Interruptible sleep (backoff between connection attempts).
        pub fn sleep(&self, d: Duration) {
            self.poll(None, d);
        }
        pub fn wait_socket(&self, ws: &WebSocket<TcpStream>, want_write: bool, timeout: Duration) {
            self.poll(Some((ws.get_ref().as_raw_fd(), want_write)), timeout);
        }
    }
}

#[cfg(not(unix))]
use poll_wake::{Sleeper, Waker, wake_pair};

/// Fallback without poll(2): 1 ms polling (costs wakeups, still correct).
#[cfg(not(unix))]
mod poll_wake {
    use std::{net::TcpStream, time::Duration};
    use tungstenite::WebSocket;
    pub struct Waker;
    pub struct Sleeper;
    pub fn wake_pair() -> std::io::Result<(Waker, Sleeper)> {
        Ok((Waker, Sleeper))
    }
    impl Waker {
        pub fn wake(&self) {}
    }
    impl Sleeper {
        pub fn sleep(&self, d: Duration) {
            std::thread::sleep(d);
        }
        pub fn wait_socket(&self, _ws: &WebSocket<TcpStream>, _w: bool, _t: Duration) {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}
