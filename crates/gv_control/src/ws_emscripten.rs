//! Browser transport (wasm32-unknown-emscripten): emscripten's `<emscripten/websocket.h>` over the
//! JS `WebSocket` (browsers, and node >= 22 for tests). Single-threaded: JS callbacks only push
//! into a thread-local queue between frames; [`crate::Hub::pump`] drains it inside the frame.
//! Reconnects with exponential backoff via `emscripten_async_call`. One link per page.
use crate::link::{Inbound, Link, LinkState};
use std::{
    cell::RefCell,
    collections::VecDeque,
    ffi::{CString, c_char, c_void},
};

#[repr(C)]
struct CreateAttrs {
    url: *const c_char,
    protocols: *const c_char,
    create_on_main_thread: bool,
}
#[repr(C)]
struct OpenEvent {
    socket: i32,
}
#[repr(C)]
struct MessageEvent {
    socket: i32,
    data: *const u8,
    num_bytes: u32,
    is_text: bool,
}
#[repr(C)]
struct CloseEvent {
    socket: i32,
    was_clean: bool,
    code: u16,
    reason: [c_char; 512],
}

type OpenCb = extern "C" fn(i32, *const OpenEvent, *mut c_void) -> bool;
type MsgCb = extern "C" fn(i32, *const MessageEvent, *mut c_void) -> bool;
type CloseCb = extern "C" fn(i32, *const CloseEvent, *mut c_void) -> bool;
type ArgCb = extern "C" fn(*mut c_void);

/// EM_CALLBACK_THREAD_CONTEXT_CALLING_THREAD
const CALLING_THREAD: usize = 2;

// rustc passes `-lwebsocket.js` to emcc, which pulls in emscripten's libwebsocket.js.
#[link(name = "websocket.js")]
unsafe extern "C" {
    fn emscripten_websocket_new(attrs: *mut CreateAttrs) -> i32;
    fn emscripten_websocket_send_utf8_text(sock: i32, text: *const c_char) -> i32;
    fn emscripten_websocket_close(sock: i32, code: u16, reason: *const c_char) -> i32;
    fn emscripten_websocket_delete(sock: i32) -> i32;
    fn emscripten_websocket_set_onopen_callback_on_thread(sock: i32, ud: *mut c_void, cb: OpenCb, t: usize) -> i32;
    fn emscripten_websocket_set_onmessage_callback_on_thread(sock: i32, ud: *mut c_void, cb: MsgCb, t: usize) -> i32;
    fn emscripten_websocket_set_onclose_callback_on_thread(sock: i32, ud: *mut c_void, cb: CloseCb, t: usize) -> i32;
}
unsafe extern "C" {
    fn emscripten_async_call(f: ArgCb, arg: *mut c_void, millis: i32);
    fn emscripten_run_script_int(script: *const c_char) -> i32;
}

/// The node parent pid (`process.ppid`, re-read on every call), or None in a browser.
fn node_ppid() -> Option<u32> {
    let js = c"(typeof process === 'object' && process && typeof process.ppid === 'number') ? process.ppid : -1";
    // SAFETY: a NUL-terminated script; the call only evaluates it and returns an int.
    let p = unsafe { emscripten_run_script_int(js.as_ptr()) };
    u32::try_from(p).ok()
}

struct State {
    url: String,
    shown: String,
    sock: i32,
    connected: bool,
    generation: u64,
    inbox: VecDeque<Inbound>,
    delay_ms: i32,
    min_ms: i32,
    max_ms: i32,
    stopped: bool,
    reconnect_scheduled: bool,
    /// The launcher (gv-mcp) when it is our node parent: `?parent_pid=` in the control URL.
    parent: Option<u32>,
    /// The launcher is gone: no more reconnects, and the hub asks the driver to quit.
    orphaned: bool,
}

thread_local! {
    static ST: RefCell<Option<State>> = const { RefCell::new(None) };
    static WAKER: std::cell::Cell<Option<fn()>> = const { std::cell::Cell::new(None) };
}

/// See [`crate::set_message_waker`].
pub fn set_message_waker(f: Option<fn()>) {
    WAKER.with(|w| w.set(f));
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    ST.with(|s| s.borrow_mut().as_mut().map(f))
}

// Callback ABI (emscripten/websocket.h): `(int eventType, const Event *e, void *userData)`.
// The socket handle is `e->socket`; eventType is always 0 in emscripten 4.0.

extern "C" fn on_open(_event_type: i32, e: *const OpenEvent, _: *mut c_void) -> bool {
    if e.is_null() {
        return true;
    }
    // SAFETY: emscripten passes a valid event pointer for the duration of the callback.
    let sock = unsafe { (*e).socket };
    let shown = with(|s| {
        if s.sock != sock {
            return None;
        }
        s.connected = true;
        s.generation += 1;
        s.delay_ms = s.min_ms;
        Some(s.shown.clone())
    })
    .flatten();
    if let Some(shown) = shown {
        log::info!(target: "control", "connected to bridge {shown}");
    }
    true
}

extern "C" fn on_message(_event_type: i32, e: *const MessageEvent, _: *mut c_void) -> bool {
    if e.is_null() {
        return true;
    }
    // SAFETY: emscripten passes a valid event pointer for the duration of the callback.
    let e = unsafe { &*e };
    let sock = e.socket;
    if e.is_text && !e.data.is_null() {
        // Text frames arrive NUL-terminated; num_bytes includes the NUL.
        // SAFETY: `data` points to `num_bytes` readable bytes owned by emscripten for this call.
        let bytes = unsafe { std::slice::from_raw_parts(e.data, e.num_bytes.saturating_sub(1) as usize) };
        if let Ok(text) = std::str::from_utf8(bytes) {
            let queued = with(|s| {
                if s.sock == sock {
                    let g = s.generation;
                    s.inbox.push_back((g, text.to_owned()));
                    return true;
                }
                false
            });
            // outside the borrow: the waker pumps the hub, which drains the inbox
            if queued == Some(true)
                && let Some(wake) = WAKER.with(|w| w.get())
            {
                wake();
            }
        }
    }
    true
}

extern "C" fn on_close(_event_type: i32, e: *const CloseEvent, _: *mut c_void) -> bool {
    if e.is_null() {
        return true;
    }
    // SAFETY: emscripten passes a valid event pointer for the duration of the callback.
    let sock = unsafe { (*e).socket };
    let was = with(|s| {
        if s.sock != sock {
            return false;
        }
        let was = s.connected;
        s.connected = false;
        // SAFETY: `sock` is a handle created by emscripten_websocket_new and not yet deleted.
        unsafe { emscripten_websocket_delete(sock) };
        s.sock = -1;
        was
    })
    .unwrap_or(false);
    if was {
        log::info!(target: "control", "bridge connection lost; reconnecting");
    }
    schedule_reconnect();
    true
}

extern "C" fn reconnect(_: *mut c_void) {
    // Under node, the bridge going away usually means gv-mcp died: when the process that
    // launched us is no longer our parent, its bridge and token are gone for good.
    let parent = with(|s| {
        s.reconnect_scheduled = false;
        s.parent
    })
    .flatten();
    if let Some(p) = parent
        && node_ppid().is_some_and(|now| now != p)
    {
        with(|s| {
            s.orphaned = true;
            s.stopped = true;
        });
        log::warn!(target: "control", "the process that launched this engine (gv-mcp) is gone; asking the driver to quit");
        return;
    }
    open_socket();
}

fn schedule_reconnect() {
    let delay = with(|s| {
        if s.stopped || s.reconnect_scheduled {
            return None;
        }
        s.reconnect_scheduled = true;
        let d = s.delay_ms;
        s.delay_ms = (s.delay_ms * 2).min(s.max_ms);
        Some(d)
    })
    .flatten();
    if let Some(d) = delay {
        // SAFETY: plain timer registration with a static callback and null user data.
        unsafe { emscripten_async_call(reconnect, std::ptr::null_mut(), d) };
    }
}

fn open_socket() {
    let ok = with(|s| {
        if s.stopped {
            return true;
        }
        let Ok(url) = CString::new(s.url.clone()) else {
            return true;
        };
        let mut attrs = CreateAttrs { url: url.as_ptr(), protocols: std::ptr::null(), create_on_main_thread: true };
        // SAFETY: attrs and the URL string outlive the call.
        let sock = unsafe { emscripten_websocket_new(&mut attrs) };
        if sock <= 0 {
            return false;
        }
        s.sock = sock;
        // SAFETY: `sock` is a fresh valid handle; callbacks are static functions.
        unsafe {
            emscripten_websocket_set_onopen_callback_on_thread(sock, std::ptr::null_mut(), on_open, CALLING_THREAD);
            emscripten_websocket_set_onmessage_callback_on_thread(sock, std::ptr::null_mut(), on_message, CALLING_THREAD);
            emscripten_websocket_set_onclose_callback_on_thread(sock, std::ptr::null_mut(), on_close, CALLING_THREAD);
        }
        true
    })
    .unwrap_or(true);
    if !ok {
        schedule_reconnect();
    }
}

pub struct WsLink {
    shown: String,
}

impl WsLink {
    /// `full_url` includes the token; `shown` is the redacted form for logs. `parent`: the
    /// launcher's pid (`?parent_pid=`), honoured under node when it is our parent right now.
    pub fn connect(full_url: String, shown: String, min_ms: i32, max_ms: i32, parent: Option<u32>) -> WsLink {
        let parent = parent.filter(|p| node_ppid() == Some(*p));
        ST.with(|s| {
            if let Some(old) = s.borrow_mut().take()
                && old.sock > 0
            {
                // SAFETY: closing/deleting a handle we created.
                unsafe {
                    emscripten_websocket_close(old.sock, 1000, std::ptr::null());
                    emscripten_websocket_delete(old.sock);
                }
            }
            *s.borrow_mut() = Some(State {
                url: full_url,
                shown: shown.clone(),
                sock: -1,
                connected: false,
                generation: 0,
                inbox: VecDeque::new(),
                delay_ms: min_ms.max(1),
                min_ms: min_ms.max(1),
                max_ms: max_ms.max(min_ms.max(1)),
                stopped: false,
                reconnect_scheduled: false,
                parent,
                orphaned: false,
            });
        });
        open_socket();
        WsLink { shown }
    }
}

impl Link for WsLink {
    fn state(&self) -> LinkState {
        with(|s| LinkState { connected: s.connected, generation: s.generation, orphaned: s.orphaned }).unwrap_or_default()
    }
    fn try_recv(&mut self) -> Option<Inbound> {
        with(|s| s.inbox.pop_front()).flatten()
    }
    fn send(&mut self, generation: u64, msg: String) {
        with(|s| {
            if s.connected
                && s.generation == generation
                && s.sock > 0
                && let Ok(c) = CString::new(msg)
            {
                // SAFETY: valid socket handle and NUL-terminated string for the call.
                unsafe { emscripten_websocket_send_utf8_text(s.sock, c.as_ptr()) };
            }
        });
    }
    fn queued(&self) -> usize {
        with(|s| s.inbox.len()).unwrap_or(0)
    }
    fn target(&self) -> String {
        self.shown.clone()
    }
    fn shutdown(&mut self, _timeout: std::time::Duration) {
        with(|s| {
            s.stopped = true;
            if s.sock > 0 {
                // SAFETY: closing a handle we created; the browser flushes queued frames first.
                unsafe { emscripten_websocket_close(s.sock, 1000, std::ptr::null()) };
            }
            s.connected = false;
        });
    }
}
