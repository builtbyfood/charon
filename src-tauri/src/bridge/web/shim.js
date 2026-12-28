// Charon: runs in the console page before any of the vendor's scripts.
// - The page lives in a frame of another site, where the browser drops its
//   SameSite=Strict cookies, so document.cookie is kept in memory, preset with the
//   stand-in session values Charon's proxy knows how to swap for the real ones.
// - Reading window.parent.document throws across origins: the page sees itself as parent.
// - Keys still held when the page loses the keyboard are let go, and the page keeps its
//   key handlers when the pointer leaves the picture (it would miss a key-up).
// - While a key is down, the browser's own repeats are reported to the proxy, which
//   makes the repeats (keys.rs).
// - Charon's tab asks for screenshots, the size and idle waits with postMessage; both the
//   sender window and its origin are checked, and nothing else is accepted.
(function (C) {
  "use strict";
  var host = window.parent;
  var framed = host !== window;

  var jar = Object.create(null);
  Object.keys(C.cookies).forEach(function (k) { jar[k] = C.cookies[k]; });
  Object.defineProperty(document, "cookie", {
    configurable: true,
    get: function () { return Object.keys(jar).map(function (k) { return k + "=" + jar[k]; }).join("; "); },
    set: function (line) {
      var parts = String(line).split(";"), i = parts[0].indexOf("=");
      if (i < 1) return;
      var name = parts[0].slice(0, i).trim(), value = parts[0].slice(i + 1).trim();
      var gone = value === "" || parts.slice(1).some(function (p) {
        var m = /^\s*(expires|max-age)\s*=\s*(.*)$/i.exec(p);
        if (!m) return false;
        return m[1].toLowerCase() === "max-age" ? Number(m[2]) <= 0 : Date.parse(m[2]) < Date.now();
      });
      if (gone) delete jar[name]; else jar[name] = value;
    },
  });

  if (!framed) return;
  try { Object.defineProperty(window, "parent", { configurable: true, value: window }); } catch (e) { window.parent = window; }

  // ---- the tab this page belongs to
  var home = null;
  try { home = C.parents.indexOf(window.location.ancestorOrigins[0]) >= 0 ? window.location.ancestorOrigins[0] : null; } catch (e) { /* no ancestorOrigins */ }
  function tell(msg) {
    // The browser delivers a message only if the parent really has that origin.
    (home ? [home] : C.parents).forEach(function (o) { try { host.postMessage(msg, o); } catch (e) { /* not that one */ } });
  }
  function canvas() { return document.getElementById(C.canvas); }

  // ---- frames, so a picture that stopped is reported as such
  var frames = 0, lastFrame = 0;
  function count(proto, name) {
    if (!proto || !proto[name]) return;
    var orig = proto[name];
    proto[name] = function () {
      if (this.canvas && this.canvas.id === C.canvas) { frames++; lastFrame = Date.now(); }
      return orig.apply(this, arguments);
    };
  }
  count(window.WebGLRenderingContext && WebGLRenderingContext.prototype, "drawArrays");
  ["drawArrays", "drawElements", "drawArraysInstanced", "drawElementsInstanced"].forEach(function (name) {
    count(window.WebGL2RenderingContext && WebGL2RenderingContext.prototype, name);
  });
  // A WebGL 2 picture is gone after each frame unless it is asked to stay, and a
  // screenshot would be black.
  var getContext = HTMLCanvasElement.prototype.getContext;
  HTMLCanvasElement.prototype.getContext = function (type, options) {
    if (type === "webgl2" && this.id === C.canvas) return getContext.call(this, type, Object.assign({}, options, { preserveDrawingBuffer: true }));
    return getContext.apply(this, arguments);
  };
  count(window.CanvasRenderingContext2D && CanvasRenderingContext2D.prototype, "putImageData");

  function state() {
    var c = canvas(), r = c ? c.getBoundingClientRect() : null;
    return {
      width: c ? c.width : 0, height: c ? c.height : 0,
      found: !!c,
      rect: r ? { x: r.left, y: r.top, w: r.width, h: r.height } : null,
      dpr: window.devicePixelRatio || 1,
      frame_age_ms: lastFrame ? Date.now() - lastFrame : null,
      frames_total: frames,
      page_visible: document.visibilityState === "visible",
    };
  }
  function sleep(ms) { return new Promise(function (r) { setTimeout(r, ms); }); }
  function wantCanvas() {
    var c = canvas();
    if (!c || !c.width || !frames) throw new Error("nothing on screen yet");
    return c;
  }

  async function shot(scale) {
    var c = wantCanvas(), t0 = Date.now();
    while (Date.now() - lastFrame < 150 && Date.now() - t0 < 1000) await sleep(50);
    scale = Math.min(1, Math.max(0.25, Number(scale) || 0.5));
    var out = document.createElement("canvas");
    out.width = Math.max(1, Math.round(c.width * scale));
    out.height = Math.max(1, Math.round(c.height * scale));
    var g = out.getContext("2d");
    g.imageSmoothingQuality = "high";
    g.drawImage(c, 0, 0, out.width, out.height);
    var s = state();
    s.png_b64 = out.toDataURL("image/png").split(",")[1];
    s.scale = scale; s.image_width = out.width; s.image_height = out.height;
    return s;
  }
  // Idle = no change of the picture for 500 ms. The console redraws unchanged tiles, so
  // the picture's own content decides, not the frame count.
  async function idle(limit) {
    var c = wantCanvas();
    var small = document.createElement("canvas"); small.width = 160; small.height = 100;
    var g = small.getContext("2d", { willReadFrequently: true });
    function sample() {
      g.drawImage(c, 0, 0, small.width, small.height);
      var d = g.getImageData(0, 0, small.width, small.height).data, h = 2166136261;
      for (var i = 0; i < d.length; i += 4) h = Math.imul(Math.imul(Math.imul(h ^ d[i], 16777619) ^ d[i + 1], 16777619) ^ d[i + 2], 16777619);
      return h;
    }
    var start = Date.now(), from = frames, last = sample(), since = start;
    limit = Math.min(120000, Math.max(500, Number(limit) || 10000));
    function done(ok) {
      var s = state();
      s.idle = ok; s.waited_ms = Date.now() - start; s.frames_seen = frames - from;
      return s;
    }
    while (Date.now() - start < limit) {
      await sleep(100);
      var h = sample();
      if (h !== last) { last = h; since = Date.now(); } else if (Date.now() - since >= 500) return done(true);
    }
    return done(false);
  }

  // ---- keys
  var seq = 0, lastHeld = 0;
  function signal(what) {
    fetch(C.keys, { method: "POST", body: what + ++seq, keepalive: true }).catch(function () { /* the tab is closing */ });
  }
  // The page takes its key handlers off the picture when the pointer leaves it, and
  // puts them on again, once more each time, when it comes back.
  function grab(c) {
    if (!c) return;
    if (!c.hasAttribute("tabindex")) { c.tabIndex = -1; c.style.outline = "none"; }
    if (document.activeElement !== c) c.focus({ preventScroll: true });
  }
  window.addEventListener("mouseout", function (e) { if (e.target === canvas()) e.stopImmediatePropagation(); }, true);
  window.addEventListener("mouseover", function (e) {
    if (e.target !== canvas()) return;
    e.stopImmediatePropagation();
    if (document.hasFocus()) grab(e.target);
  }, true);
  // A canvas takes no focus by itself: without this, a click on it takes the keyboard away.
  window.addEventListener("mousedown", function (e) { if (e.target === canvas()) grab(e.target); }, true);
  var held = Object.create(null);
  function letGo() {
    Object.keys(held).forEach(function (code) {
      var h = held[code];
      delete held[code];
      var up = new KeyboardEvent("keyup", { key: h.key, code: h.code, location: h.location, bubbles: true, cancelable: true });
      // The vendor's code reads the old numeric fields, which the constructor ignores.
      ["keyCode", "which"].forEach(function (f) { Object.defineProperty(up, f, { value: h.keyCode }); });
      h.target.dispatchEvent(up);
    });
  }
  window.addEventListener("keydown", function (e) {
    if (e.ctrlKey && e.shiftKey && !e.altKey && !e.metaKey && e.code === "KeyV") {
      e.preventDefault(); e.stopImmediatePropagation();
      letGo();
      if (e.isTrusted && !e.repeat) tell({ charon: "sendtext" });
      return;
    }
    if (e.isTrusted && e.repeat && Date.now() - lastHeld >= 100) { lastHeld = Date.now(); signal("h"); }
    if (e.isTrusted) held[e.code] = { key: e.key, code: e.code, location: e.location, keyCode: e.keyCode, target: e.target };
  }, true);
  window.addEventListener("keyup", function (e) {
    delete held[e.code];
    if (e.isTrusted) { lastHeld = 0; signal("u"); }
  }, true);
  window.addEventListener("blur", function () { letGo(); signal("b"); tell({ charon: "blur" }); });
  window.addEventListener("focus", function () {
    tell({ charon: "focus" });
    setTimeout(function () { if (!document.activeElement || document.activeElement === document.body) grab(canvas()); }, 0);
  });

  // ---- a login form of the page's own (consoles Charon doesn't know). Charon has signed
  // in already; nobody should type a password there. The known page has one that flashes
  // by while it loads, so it counts only when it stays.
  if (C.watchLogin) {
    var since = 0, told = false;
    var asks = function (root) {
      return Array.prototype.some.call(root.querySelectorAll("input[type=password]"), function (i) {
        return i.getClientRects().length > 0 && getComputedStyle(i).visibility !== "hidden";
      });
    };
    var login = function (shown) { if (shown !== told) { told = shown; tell({ charon: "login", shown: shown }); } };
    setInterval(function () {
      if (!asks(document)) { since = 0; login(false); return; }
      since = since || Date.now();
      if (Date.now() - since >= 1500) login(true);
    }, 250);
    // Also inside a component, where the search above doesn't look.
    window.addEventListener("focusin", function (e) {
      var t = e.composedPath()[0];
      if (t && t.type === "password") { t.blur(); login(true); }
    }, true);
  }

  // ---- requests from the tab
  window.addEventListener("message", function (e) {
    var m = e.data;
    if (!m || typeof m.charon !== "string") return;
    e.stopImmediatePropagation();
    if (e.source !== host || C.parents.indexOf(e.origin) < 0) return;
    if (m.charon === "focus") {
      window.focus();
      grab(canvas());
      return;
    }
    var work = m.charon === "info" ? Promise.resolve().then(state)
      : m.charon === "shot" ? shot(m.scale)
      : m.charon === "idle" ? idle(m.limit) : null;
    if (!work) return;
    work.then(function (r) { r.charon = "reply"; r.id = m.id; r.ok = true; return r; },
      function (err) { return { charon: "reply", id: m.id, ok: false, error: String((err && err.message) || err) }; })
      .then(function (r) { host.postMessage(r, e.origin); });
  });
  tell({ charon: "ready" });
})
