// gravivarg bundle downloads for wasm32-unknown-emscripten (linked with --js-library):
// `bundle.download` and `--bundle=<url>` in the browser and under node (docs/systems/bundles.md).
//
// Protocol (completion queue; Rust drains it in Assets::poll):
//   Rust -> JS  gv_bundle_fetch(id, url_ptr, url_len, max_bytes, timeout_ms)   numbers are f64
//   JS -> Rust  _gv_bundle_alloc(id, len) -> ptr   Rust-owned buffer; JS copies into it
//   JS -> Rust  _gv_bundle_done(id, status, len)   200 body | other HTTP status (body = text)
//               -1 network/CORS | -2 timeout | -4 larger than max_bytes | -5 bad URL
//               (negative statuses carry a UTF-8 message in the buffer)
//
// The body is read as a stream and the fetch aborted as soon as it passes max_bytes, so a
// hostile server cannot make the page buffer more than the bundle limit. No credentials or
// cookies are sent. Rules as in gv_io.js: read HEAPU8 only after the alloc (memory may grow);
// never throw through Rust frames.
addToLibrary({
  gv_bundle_fetch__deps: ['$UTF8ToString', 'gv_bundle_alloc', 'gv_bundle_done'],
  gv_bundle_fetch: (id, url_ptr, url_len, max_bytes, timeout_ms) => {
    const url = UTF8ToString(url_ptr, url_len);
    const deliver = (status, buf) => {
      try {
        const n = buf ? buf.length : 0;
        if (n > 0) {
          const ptr = _gv_bundle_alloc(id, n);   // may grow memory
          if (ptr) HEAPU8.set(buf, ptr);
        }
        _gv_bundle_done(id, status, n);
      } catch (e) {}
    };
    const fail = (status, msg) => deliver(status, new TextEncoder().encode(String(msg)));
    const isNode = (typeof ENVIRONMENT_IS_NODE != 'undefined') && ENVIRONMENT_IS_NODE;
    if (isNode && url.indexOf('://') < 0) {
      fail(-5, 'relative URLs need a page to resolve against; under node use http://host/file.gvpk');
      return;
    }
    if (typeof fetch == 'undefined') {
      fail(-1, 'this JavaScript runtime has no fetch()');
      return;
    }
    const ac = (typeof AbortController != 'undefined') ? new AbortController() : null;
    let why = 0;   // -2 timeout, -4 too large (set before aborting)
    const timer = setTimeout(() => { why = -2; if (ac) ac.abort(); }, Math.max(1, timeout_ms));
    const done = (status, buf) => { clearTimeout(timer); deliver(status, buf); };
    const failDone = (status, msg) => { clearTimeout(timer); fail(status, msg); };
    fetch(url, { credentials: 'omit', redirect: 'follow', cache: 'no-store', signal: ac ? ac.signal : undefined })
      .then(async (resp) => {
        if (!resp.ok) {
          // At most 4 KiB of an error body (it may be endless), then cancel.
          let text = '';
          try {
            if (resp.body && resp.body.getReader) {
              const reader = resp.body.getReader();
              const parts = [];
              let n = 0;
              while (n < 4096) {
                const { done: end, value } = await reader.read();
                if (end) break;
                parts.push(value);
                n += value.length;
              }
              try { reader.cancel(); } catch (e) {}
              const all = new Uint8Array(n);
              let at = 0;
              for (const p of parts) { all.set(p, at); at += p.length; }
              text = new TextDecoder().decode(all.subarray(0, 4096)).slice(0, 200);
            }
          } catch (e) {}
          if (ac) ac.abort();
          failDone(resp.status, text);
          return;
        }
        const cl = Number(resp.headers.get('content-length'));
        if (cl > max_bytes) {
          why = -4;
          if (ac) ac.abort();
          failDone(-4, `Content-Length ${cl} exceeds ${max_bytes}`);
          return;
        }
        const chunks = [];
        let total = 0;
        if (resp.body && resp.body.getReader) {
          const reader = resp.body.getReader();
          for (;;) {
            const { done: end, value } = await reader.read();
            if (end) break;
            total += value.length;
            if (total > max_bytes) {
              why = -4;
              try { reader.cancel(); } catch (e) {}
              if (ac) ac.abort();
              failDone(-4, `more than ${max_bytes} bytes`);
              return;
            }
            chunks.push(value);
          }
        } else {
          const b = new Uint8Array(await resp.arrayBuffer());
          if (b.length > max_bytes) { failDone(-4, `more than ${max_bytes} bytes`); return; }
          chunks.push(b);
          total = b.length;
        }
        const out = new Uint8Array(total);
        let at = 0;
        for (const c of chunks) { out.set(c, at); at += c.length; }
        done(200, out);
      })
      .catch((e) => {
        if (why == -4) return;   // already reported
        if (why == -2) { failDone(-2, 'timed out'); return; }
        const msg = (e && e.message) ? e.message : String(e);
        failDone(-1, msg + (e && e.cause && e.cause.code ? ` (${e.cause.code})` : ''));
      });
  },
});
