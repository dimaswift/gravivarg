//! Browser integration (JS glue in `js/gv_platform.js`, linked with `--js-library`).
//!
//! Every function here exists on all targets; natively they are no-ops or return neutral
//! values, so engine code never needs `cfg` for them.
//!
//! - [`args`]: command-line arguments. Web: `std::env::args` (from `Module.arguments`) plus the
//!   page URL query, mapped by [`parse_query_args`]: `?mode=nogpu&ticks=600&print-hash` →
//!   `--mode=nogpu --ticks=600 --print-hash`; `?arg=X` passes `X` verbatim.
//! - Page shell hooks: [`set_status`], [`set_progress`], [`notify_ready`], [`report_error`],
//!   [`notify_exit`] call `Module.gvStatus / gvProgress / gvReady / gvError / gvExit` if the page
//!   defines them (web/index.html does).
//! - [`page_visible`] + `InputEvent::VisibilityChanged` (dispatched from a `visibilitychange`
//!   listener installed when the window starts).
//! - [`main_loop`]: a browser-driven loop without a window (nogpu mode on the web).

/// Map a URL query string (`?a=1&b&arg=--c=2`) to engine arguments (`--a=1 --b --c=2`).
/// Percent-escapes and `+` (space) are decoded. Pure; tested natively.
pub fn parse_query_args(query: &str) -> Vec<String> {
    let q = query.trim_start_matches('?');
    q.split('&')
        .filter(|kv| !kv.is_empty())
        .filter_map(|kv| {
            let (k, v) = match kv.split_once('=') {
                Some((k, v)) => (decode(k), Some(decode(v))),
                None => (decode(kv), None),
            };
            let k = k.trim().to_string();
            if k.is_empty() {
                return None;
            }
            Some(match (k.as_str(), v) {
                ("arg", Some(v)) => v,
                (_, Some(v)) if k.starts_with('-') => format!("{k}={v}"),
                (_, Some(v)) => format!("--{k}={v}"),
                (_, None) if k.starts_with('-') => k,
                (_, None) => format!("--{k}"),
            })
        })
        .collect()
}

fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < b.len() => {
                let hex = |c: u8| (c as char).to_digit(16);
                match (hex(b[i + 1]), hex(b[i + 2])) {
                    (Some(h), Some(l)) => {
                        out.push((h * 16 + l) as u8);
                        i += 2;
                    }
                    _ => out.push(b'%'),
                }
            }
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Engine arguments without the program name. Native: `std::env::args`. Web: the same plus
/// the page URL query (see [`parse_query_args`]).
pub fn args() -> Vec<String> {
    // args_os: a non-UTF-8 argument must not panic (std::env::args would).
    let mut v: Vec<String> = std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned()).collect();
    v.extend(url_args());
    v
}

/// Arguments from the page URL query (empty natively and under node).
pub fn url_args() -> Vec<String> {
    parse_query_args(&url_query())
}

#[cfg(target_os = "emscripten")]
mod imp {
    use std::cell::RefCell;

    unsafe extern "C" {
        fn gv_platform_init();
        fn gv_platform_url_query(buf: *mut u8, cap: usize) -> usize;
        fn gv_platform_page_visible() -> i32;
        fn gv_platform_is_node() -> i32;
        fn gv_platform_mount_host_cwd() -> i32;
        fn gv_platform_set_status(ptr: *const u8, len: usize);
        fn gv_platform_set_progress(p: f64);
        fn gv_platform_ready();
        fn gv_platform_error(ptr: *const u8, len: usize);
        fn gv_platform_exit(code: i32);
        fn emscripten_set_main_loop(f: extern "C" fn(), fps: i32, simulate_infinite_loop: i32);
        fn emscripten_cancel_main_loop();
    }

    /// Called from JS (`visibilitychange`). Listed in the JS library's `__deps`, so emcc exports it.
    #[unsafe(no_mangle)]
    pub extern "C" fn gv_platform_on_visibility(visible: i32) {
        crate::app::dispatch_visibility(visible != 0);
    }

    pub fn init_page_hooks() {
        // SAFETY: JS function without arguments.
        unsafe { gv_platform_init() }
    }
    pub fn url_query() -> String {
        // SAFETY: first call asks for the length; second fills a buffer of len+1 bytes.
        let n = unsafe { gv_platform_url_query(std::ptr::null_mut(), 0) };
        if n == 0 {
            return String::new();
        }
        let mut buf = vec![0u8; n + 1];
        unsafe { gv_platform_url_query(buf.as_mut_ptr(), buf.len()) };
        buf.truncate(n);
        String::from_utf8_lossy(&buf).into_owned()
    }
    pub fn page_visible() -> bool {
        // SAFETY: plain JS call.
        unsafe { gv_platform_page_visible() != 0 }
    }
    pub fn is_node() -> bool {
        // SAFETY: plain JS call.
        unsafe { gv_platform_is_node() != 0 }
    }
    pub fn mount_host_cwd() -> bool {
        // SAFETY: plain JS call.
        unsafe { gv_platform_mount_host_cwd() != 0 }
    }
    pub fn set_status(s: &str) {
        // SAFETY: ptr/len describe a valid UTF-8 buffer for the call.
        unsafe { gv_platform_set_status(s.as_ptr(), s.len()) }
    }
    pub fn set_progress(p: f32) {
        // SAFETY: plain JS call.
        unsafe { gv_platform_set_progress(p as f64) }
    }
    pub fn notify_ready() {
        // SAFETY: plain JS call.
        unsafe { gv_platform_ready() }
    }
    pub fn report_error(s: &str) {
        // SAFETY: ptr/len describe a valid UTF-8 buffer for the call.
        unsafe { gv_platform_error(s.as_ptr(), s.len()) }
    }
    pub fn notify_exit(code: i32) {
        // SAFETY: plain JS call (it defers to a fresh JS task; never exit() here).
        unsafe { gv_platform_exit(code) }
    }

    thread_local! {
        static LOOP: RefCell<Option<Box<dyn FnMut() -> bool>>> = RefCell::new(None);
    }
    extern "C" fn loop_tick() {
        let keep = LOOP.with(|l| {
            let mut l = l.borrow_mut();
            match l.as_mut() {
                Some(f) => std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or_else(|_| {
                    log::error!(target: "platform", "main loop callback panicked; stopping");
                    false
                }),
                None => false,
            }
        });
        if !keep {
            LOOP.with(|l| l.borrow_mut().take());
            // SAFETY: cancels the loop registered by main_loop.
            unsafe { emscripten_cancel_main_loop() };
        }
    }
    pub fn main_loop(f: Box<dyn FnMut() -> bool>) {
        LOOP.with(|l| *l.borrow_mut() = Some(f));
        // SAFETY: fps 0 = requestAnimationFrame; returns immediately (no infinite-loop unwind).
        unsafe { emscripten_set_main_loop(loop_tick, 0, 0) };
    }
}

#[cfg(not(target_os = "emscripten"))]
mod imp {
    pub fn url_query() -> String {
        String::new()
    }
    pub fn page_visible() -> bool {
        true
    }
    pub fn is_node() -> bool {
        false
    }
    pub fn mount_host_cwd() -> bool {
        true
    }
    pub fn set_status(_: &str) {}
    pub fn set_progress(_: f32) {}
    pub fn notify_ready() {}
    pub fn report_error(_: &str) {}
    pub fn notify_exit(_: i32) {}
    pub fn main_loop(mut f: Box<dyn FnMut() -> bool>) {
        while f() {}
    }
}

#[cfg(target_os = "emscripten")]
pub(crate) use imp::init_page_hooks;

/// Raw `location.search` of the page (empty natively / under node).
pub fn url_query() -> String {
    imp::url_query()
}
/// True when this wasm build runs under node (tests, nogpu hash checks); false natively and in
/// browsers.
pub fn is_node() -> bool {
    imp::is_node()
}
/// Node: expose the host working directory at the same path in emscripten's FS and `chdir`
/// there (NODEFS), so relative paths behave like natively. Native: no-op. Browser: false.
pub fn mount_host_cwd() -> bool {
    imp::mount_host_cwd()
}
/// Web: `document.visibilityState != "hidden"`. Native: always true.
pub fn page_visible() -> bool {
    imp::page_visible()
}
/// Web: show a status line in the page shell (loading overlay). Native: no-op.
pub fn set_status(text: &str) {
    imp::set_status(text)
}
/// Web: loading progress 0..1 in the page shell. Native: no-op.
pub fn set_progress(p: f32) {
    imp::set_progress(p.clamp(0.0, 1.0))
}
/// Web: the first frame is up; the page hides its loading overlay. Native: no-op.
pub fn notify_ready() {
    imp::notify_ready()
}
/// Web: show the page's error overlay with `text`. Native: no-op (log it yourself).
pub fn report_error(text: &str) {
    imp::report_error(text)
}
/// Web: tell the page the engine finished with `code` (from a fresh JS task). Native: no-op.
pub fn notify_exit(code: i32) {
    imp::notify_exit(code)
}
/// Run `f` once per browser frame until it returns false (web; returns immediately). Natively
/// it simply loops until `f` returns false (callers pace themselves).
pub fn main_loop(f: impl FnMut() -> bool + 'static) {
    imp::main_loop(Box::new(f))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_to_args() {
        assert_eq!(parse_query_args("?mode=nogpu&ticks=600&print-hash"), vec!["--mode=nogpu", "--ticks=600", "--print-hash"]);
        assert_eq!(parse_query_args("arg=--seed%3D7&arg=--paused"), vec!["--seed=7", "--paused"]);
        assert_eq!(parse_query_args("?scene=core%3A%2Fscenes%2Fa.scene.json"), vec!["--scene=core:/scenes/a.scene.json"]);
        assert_eq!(parse_query_args("?title=hello+world"), vec!["--title=hello world"]);
        assert_eq!(parse_query_args("?--ticks=5&&=x&"), vec!["--ticks=5"]);
        assert_eq!(parse_query_args(""), Vec::<String>::new());
        assert_eq!(parse_query_args("?bad=%zz%4"), vec!["--bad=%zz%4"]);
    }

    #[test]
    fn url_args_empty_without_a_page() {
        // natively and under node there is no `location`
        assert!(url_args().is_empty());
        assert!(page_visible());
    }

    #[cfg(not(target_os = "emscripten"))]
    #[test]
    fn native_web_hooks_are_harmless() {
        assert!(page_visible());
        set_status("x");
        set_progress(2.0);
        notify_ready();
        report_error("e");
        notify_exit(0);
        assert!(url_args().is_empty());
        let mut n = 0;
        main_loop(move || {
            n += 1;
            n < 3
        });
    }
}
