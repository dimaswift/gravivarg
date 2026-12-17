// gv_platform web glue (emscripten --js-library). Linked by apps/gravivarg/build.rs via
// crates/gv_platform/web_link_args.rs (every crates/*/js/*.js file is linked the same way).
//
// Rules for engine JS libraries:
//  * Rust -> JS: functions declared here are imported by `unsafe extern "C"` blocks in Rust.
//  * JS -> Rust: call exported Rust `#[unsafe(no_mangle)] extern "C"` fns as `_name(...)`, and
//    list them in the caller's `__deps` so emcc exports them (no EXPORTED_FUNCTIONS needed).
//  * Never cache HEAPU8 across a call into wasm (memory growth replaces the buffer).
//  * Never call exit() synchronously from code that Rust called (it throws through Rust
//    frames and aborts); defer with setTimeout as gv_platform_exit does.
//  * Page shell hooks are optional `Module.gv*` callbacks (web/index.html defines them), so
//    the same build also runs under node (tests, nogpu) where there is no document.
addToLibrary({
  $GVPlatform: { visible: true, hooked: false, dpr: 1 },

  gv_platform_init__deps: ['$GVPlatform', 'gv_platform_on_visibility'],
  gv_platform_init: () => {
    if (GVPlatform.hooked || typeof document == 'undefined') return;
    GVPlatform.hooked = true;
    GVPlatform.visible = document.visibilityState != 'hidden';
    document.addEventListener('visibilitychange', () => {
      const v = document.visibilityState != 'hidden';
      if (v == GVPlatform.visible) return;
      GVPlatform.visible = v;
      try { _gv_platform_on_visibility(v ? 1 : 0); } catch (e) { console.error('gv_platform_on_visibility:', e); }
    });
    // sokol_app recomputes the canvas backing size and dpi_scale only on window 'resize'. A
    // devicePixelRatio change alone (window moved to another monitor, browser zoom that keeps
    // the CSS size) fires no resize, so turn it into one. Browsers report it through a
    // matchMedia query on the current resolution (re-armed after every change, since it only
    // matches the old ratio); some (headless Chrome's device emulation) never fire that, so a
    // cheap poll backs it up.
    if (typeof window != 'undefined') {
      GVPlatform.dpr = window.devicePixelRatio || 1;
      const check = () => {
        const d = window.devicePixelRatio || 1;
        if (d == GVPlatform.dpr) return;
        GVPlatform.dpr = d;
        window.dispatchEvent(new Event('resize'));
      };
      const arm = () => {
        if (typeof matchMedia != 'function') return;
        const mq = matchMedia(`(resolution: ${GVPlatform.dpr}dppx)`);
        if (mq.addEventListener) mq.addEventListener('change', () => { check(); arm(); }, { once: true });
      };
      arm();
      setInterval(check, 500);
    }
  },

  // Copy the page query (UTF-8, NUL-terminated) into buf if it fits; returns its byte length.
  // It is location.search plus `control-token` from the fragment (`#control-token=<t>`, for a
  // URL typed by hand: a fragment is never sent to a server nor shown in Chrome's console
  // `source:` lines; gv-mcp launches get the token from /__gv/launch-token instead, see
  // web/index.html). The token is then removed from the address bar; the result is cached
  // because Rust calls this twice (length, then copy).
  gv_platform_url_query__deps: ['$GVPlatform', '$stringToUTF8', '$lengthBytesUTF8'],
  gv_platform_url_query: (buf, cap) => {
    if (GVPlatform.query === undefined) {
      let q = (typeof location != 'undefined' && location.search) ? location.search : '';
      const hash = (typeof location != 'undefined' && location.hash) ? location.hash.slice(1) : '';
      const token = hash ? new URLSearchParams(hash).get('control-token') : null;
      if (token) {
        q += (q ? '&' : '?') + 'control-token=' + encodeURIComponent(token);
        try { history.replaceState(history.state, '', location.pathname + location.search); } catch (e) {}
      }
      GVPlatform.query = q;
    }
    const q = GVPlatform.query;
    const n = lengthBytesUTF8(q);
    if (buf && cap > n) stringToUTF8(q, buf, cap);
    return n;
  },

  // Node only: the host's GV_* environment variables (process.env) as `K=V` entries separated by
  // NUL bytes; copied into buf (UTF-8, NUL-terminated) if it fits; returns the byte length (0 in
  // a browser). Emscripten gives the program its own environment, so std::env never sees
  // process.env (gv_platform::web::import_node_env). The block is built on the length call
  // (buf == 0) and reused by the copy call that follows.
  gv_platform_node_env__deps: ['$GVPlatform', '$stringToUTF8', '$lengthBytesUTF8'],
  gv_platform_node_env: (buf, cap) => {
    if (!buf || GVPlatform.nodeEnv === undefined) {
      let s = '';
      if ((typeof ENVIRONMENT_IS_NODE != 'undefined') && ENVIRONMENT_IS_NODE && typeof process != 'undefined' && process.env) {
        s = Object.keys(process.env).filter((k) => /^GV_[A-Z0-9_]+$/.test(k)).sort()
          .map((k) => k + '=' + process.env[k]).join('\0');
      }
      GVPlatform.nodeEnv = s;
    }
    const s = GVPlatform.nodeEnv;
    const n = lengthBytesUTF8(s);
    if (buf && cap > n) stringToUTF8(s, buf, cap);
    return n;
  },

  // 1 under node (tests, `node gravivarg.js --mode=nogpu`), 0 in a browser.
  gv_platform_is_node: () => ((typeof ENVIRONMENT_IS_NODE != 'undefined') && ENVIRONMENT_IS_NODE) ? 1 : 0,

  // Node only: make the host's working directory visible at the same absolute path and chdir
  // there, so relative paths (packages/, saves/) resolve exactly as in the native binary.
  // No-op (returns 1) when the host FS is already visible (NODERAWFS test binaries).
  // Returns 0 in a browser or on failure (the error is printed).
  gv_platform_mount_host_cwd__deps: ['$FS', '$NODEFS'],
  gv_platform_mount_host_cwd: () => {
    if (!((typeof ENVIRONMENT_IS_NODE != 'undefined') && ENVIRONMENT_IS_NODE)) return 0;
    try {
      const cwd = process.cwd().replace(/\\/g, '/');
      if (FS.analyzePath(cwd).exists) { FS.chdir(cwd); return 1; }
      FS.mkdirTree(cwd);
      FS.mount(NODEFS, { root: process.cwd() }, cwd);
      FS.chdir(cwd);
      return 1;
    } catch (e) {
      console.error('gv_platform_mount_host_cwd:', e);
      return 0;
    }
  },

  // Node only: make a host directory (a package root given as --packages=DIR) visible at the
  // same absolute path when it lies outside the working directory mounted above, so the engine
  // reads and writes it as the native binary does. No-op (returns 1) when it is visible already
  // (inside the working directory; NODERAWFS test binaries). Returns 0 in a browser, when the
  // host has no such directory, or on failure (the error is printed).
  gv_platform_mount_host_dir__deps: ['$FS', '$NODEFS', '$UTF8ToString'],
  gv_platform_mount_host_dir: (ptr, len) => {
    if (!((typeof ENVIRONMENT_IS_NODE != 'undefined') && ENVIRONMENT_IS_NODE)) return 0;
    try {
      const dir = require('path').resolve(UTF8ToString(ptr, len)).replace(/\\/g, '/');
      if (FS.analyzePath(dir).exists) return 1;
      const fs = require('fs');
      if (!fs.existsSync(dir) || !fs.statSync(dir).isDirectory()) return 0;
      FS.mkdirTree(dir);
      FS.mount(NODEFS, { root: dir }, dir);
      return 1;
    } catch (e) {
      console.error('gv_platform_mount_host_dir:', e);
      return 0;
    }
  },

  gv_platform_page_visible: () =>
    (typeof document == 'undefined' || document.visibilityState != 'hidden') ? 1 : 0,

  gv_platform_set_status__deps: ['$UTF8ToString'],
  gv_platform_set_status: (ptr, len) => {
    const s = UTF8ToString(ptr, len);
    if (Module['gvStatus']) Module['gvStatus'](s);
  },

  gv_platform_set_progress: (p) => {
    if (Module['gvProgress']) Module['gvProgress'](p);
  },

  gv_platform_ready: () => {
    if (Module['gvReady']) Module['gvReady']();
  },

  gv_platform_error__deps: ['$UTF8ToString'],
  gv_platform_error: (ptr, len) => {
    const s = UTF8ToString(ptr, len);
    if (Module['gvError']) Module['gvError'](s); else console.error(s);
  },

  // Before sokol_audio shuts down: unhook its ScriptProcessorNode handler. An `audioprocess`
  // event the browser already queued would otherwise call _saudio_emsc_pull after the sample
  // buffer is freed (an assertion abort in debug builds).
  gv_platform_audio_detach: () => {
    const node = Module._saudio_node;
    if (node) node.onaudioprocess = null;
  },

  // Engine finished: notify the page from a fresh task (never exit() inside a Rust callback).
  gv_platform_exit: (code) => {
    setTimeout(() => {
      if (Module['gvExit']) Module['gvExit'](code);
      else if (code != 0) console.error('gravivarg exited with code ' + code);
    }, 0);
  },
});
