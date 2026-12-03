// gravivarg asset IO for wasm32-unknown-emscripten (linked with --js-library).
//
// Link: -C link-arg=--js-library=<repo>/crates/gv_assets/js/gv_io.js
// Needed only by binaries that call gv_assets::io::web_fetch_backend() (the browser build).
//
// Protocol (all completion-queue based; Rust polls once per frame):
//   Rust -> JS  gv_io_fetch_start(id, url_ptr, url_len, offset, len)   offset/len are f64; len < 0 = whole file
//   Rust -> JS  gv_io_fetch_cancel(id)
//   JS -> Rust  _gv_io_alloc(id, len) -> ptr    Rust-owned buffer; JS copies the body into it
//   JS -> Rust  _gv_io_done(id, status, len)    status: HTTP status | 0 local FS ok | -1 network | -2 aborted | -3 local FS error
//
// Rules: never cache HEAPU8 across a call into wasm (memory growth replaces the buffer); never
// throw through Rust frames.
// Node (tests): locations without a URL scheme are read synchronously through emscripten's FS
// (MEMFS / NODERAWFS), so `cargo wtest` exercises this file without a web server.
// URLs arrive percent-encoded (gv_assets::io::web_url): '#', '?', '%' and spaces in file names
// are part of the path. The node branch decodes them back into the file name.
addToLibrary({
  $GVIO: { aborts: {} },

  gv_io_fetch_start__deps: ['$GVIO', '$UTF8ToString', '$FS', 'gv_io_alloc', 'gv_io_done'],
  gv_io_fetch_start: (id, url_ptr, url_len, offset, len) => {
    const url = UTF8ToString(url_ptr, url_len);
    const ranged = len >= 0;
    const isNode = (typeof ENVIRONMENT_IS_NODE != 'undefined') && ENVIRONMENT_IS_NODE;
    const deliver = (status, buf) => {
      const n = buf ? buf.length : 0;
      if (n > 0) {
        const ptr = _gv_io_alloc(id, n);   // may grow memory
        if (ptr) HEAPU8.set(buf, ptr);     // so read HEAPU8 only after the alloc
      }
      _gv_io_done(id, status, n);
    };
    if (ranged && len <= 0) { deliver(0, null); return; }   // empty range: nothing to fetch
    if (isNode && url.indexOf('://') < 0) {
      let data;
      try {
        data = FS.readFile(decodeURIComponent(url));   // Uint8Array
      } catch (e) {
        deliver(-3, null);
        return;
      }
      if (ranged) data = data.subarray(offset, offset + len);
      deliver(0, data);
      return;
    }
    const headers = {};
    if (ranged) headers['Range'] = `bytes=${offset}-${offset + len - 1}`;
    const ac = (typeof AbortController != 'undefined') ? new AbortController() : null;
    if (ac) GVIO.aborts[id] = ac;
    fetch(url, { headers, signal: ac ? ac.signal : undefined }).then(async (resp) => {
      if (!resp.ok) { delete GVIO.aborts[id]; deliver(resp.status, null); return; }
      let buf = new Uint8Array(await resp.arrayBuffer());
      // Server ignored Range (200 instead of 206): slice client-side (correct, but downloads all).
      if (ranged && resp.status == 200) buf = buf.subarray(offset, offset + len);
      delete GVIO.aborts[id];
      deliver(resp.status, buf);
    }).catch((e) => {
      delete GVIO.aborts[id];
      try { deliver(e && e.name == 'AbortError' ? -2 : -1, null); } catch (e2) {}
    });
  },

  gv_io_fetch_cancel__deps: ['$GVIO'],
  gv_io_fetch_cancel: (id) => { const a = GVIO.aborts[id]; if (a) a.abort(); },
});
