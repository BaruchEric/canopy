//! The preview's element picker (`src/core/pickscript.ts`): the script the
//! proxy puts in each framed page (`PICK_PATH`). It does nothing until
//! canopy's panel, the frame's parent, turns it on, so a page opened in a
//! tab of its own or framed by anyone else gets no picker. While on, it
//! outlines what the pointer is over and answers a click with what it can
//! say about that element, to the origin that turned it on and nowhere else.

/// where each preview slot serves the picker, ahead of the dev server
pub const PICK_PATH: &str = "/__canopy/pick.js";

/// the tag the proxy appends to a framed page's head
pub const PICK_TAG: &str = r#"<script src="/__canopy/pick.js"></script>"#;

/// how much of an element the page sends: the parent truncates again
pub const PICK_HTML_MAX: usize = 2000;
pub const PICK_TEXT_MAX: usize = 300;

/// Plain ES2017 script served at `PICK_PATH` and injected into framed preview pages.
pub const PICK_SCRIPT: &str = r##"(function () {
  "use strict";
  if (window.parent === window || window.__canopyPick) return;
  window.__canopyPick = true;
  var on = false;
  var origin = null;
  var box = null;
  var hovered = null;
  var STYLES = ["display", "position", "color", "background-color", "font-family", "font-size", "font-weight", "line-height", "padding", "margin", "border", "border-radius", "gap"];
  var marks = [];
  var markLayer = null;
  var MARKS_MAX = 50;
  var BLOCK = ["pointerdown", "pointerup", "mousedown", "mouseup", "dblclick", "contextmenu", "auxclick"];

  function post(msg) {
    if (origin === null) return;
    try { window.parent.postMessage(msg, origin); } catch (e) {}
  }
  function esc(s) {
    if (window.CSS && CSS.escape) return CSS.escape(s);
    return String(s).replace(/[^a-zA-Z0-9_-]/g, function (c) { return "\\" + c; });
  }
  function part(el) {
    var tag = el.tagName.toLowerCase();
    if (el.id) return tag + "#" + esc(el.id);
    var s = tag;
    var cls = typeof el.className === "string" ? el.className.trim().split(/\s+/).filter(Boolean).slice(0, 2) : [];
    for (var i = 0; i < cls.length; i++) s += "." + esc(cls[i]);
    var parent = el.parentElement;
    if (parent) {
      var same = 0, nth = 0;
      for (var k = 0; k < parent.children.length; k++) {
        var c = parent.children[k];
        if (c.tagName === el.tagName) { same++; if (c === el) nth = same; }
      }
      if (same > 1) s += ":nth-of-type(" + nth + ")";
    }
    return s;
  }
  function selectorOf(el) {
    var parts = [];
    for (var n = el; n && n.nodeType === 1 && parts.length < 5; n = n.parentElement) {
      parts.unshift(part(n));
      if (n.id || n === document.body || n === document.documentElement) break;
    }
    return parts.join(" > ");
  }
  function draw(el) {
    if (!box) {
      box = document.createElement("div");
      box.setAttribute("data-canopy-pick", "");
      box.style.cssText = "position:fixed;z-index:2147483647;pointer-events:none;box-sizing:border-box;border:2px solid #3b82f6;background:rgba(59,130,246,0.12);border-radius:2px;transition:all 60ms linear;";
      (document.body || document.documentElement).appendChild(box);
    }
    var r = el.getBoundingClientRect();
    box.style.left = r.left + "px";
    box.style.top = r.top + "px";
    box.style.width = r.width + "px";
    box.style.height = r.height + "px";
    box.style.display = "block";
  }
  function target(e) {
    var el = e.target;
    return el && el.nodeType === 1 && el !== box ? el : null;
  }
  function move(e) {
    var el = target(e);
    if (!el) return;
    hovered = el;
    draw(el);
  }
  function redraw() {
    if (hovered && hovered.isConnected) draw(hovered);
  }
  function placeMarks() {
    if (!markLayer) return;
    for (var i = 0; i < markLayer.children.length; i++) {
      var b = markLayer.children[i];
      var el = null;
      if (marks[i]) try { el = document.querySelector(marks[i]); } catch (e) {}
      if (!el) { b.style.display = "none"; continue; }
      var r = el.getBoundingClientRect();
      b.style.display = "flex";
      b.style.left = Math.max(0, Math.min(window.innerWidth - 18, r.right - 9)) + "px";
      b.style.top = Math.max(0, Math.min(window.innerHeight - 18, r.top - 9)) + "px";
    }
  }
  function setMarks(list) {
    marks = [];
    for (var i = 0; i < list.length && marks.length < MARKS_MAX; i++) if (typeof list[i] === "string") marks.push(list[i]);
    if (markLayer && markLayer.parentNode) markLayer.parentNode.removeChild(markLayer);
    markLayer = null;
    window.removeEventListener("scroll", placeMarks, true);
    window.removeEventListener("resize", placeMarks);
    if (!marks.length) return;
    markLayer = document.createElement("div");
    markLayer.setAttribute("data-canopy-marks", "");
    markLayer.style.cssText = "position:fixed;inset:0;z-index:2147483646;pointer-events:none;";
    for (var k = 0; k < marks.length; k++) {
      var b = document.createElement("div");
      b.textContent = String(k + 1);
      b.style.cssText = "position:fixed;display:none;align-items:center;justify-content:center;width:18px;height:18px;border-radius:9px;background:#3b82f6;color:#fff;font:600 11px/1 system-ui,sans-serif;box-shadow:0 1px 3px rgba(0,0,0,0.3);";
      markLayer.appendChild(b);
    }
    (document.body || document.documentElement).appendChild(markLayer);
    window.addEventListener("scroll", placeMarks, true);
    window.addEventListener("resize", placeMarks);
    placeMarks();
  }
  function swallow(e) {
    e.preventDefault();
    e.stopPropagation();
  }
  function report(el, via) {
    var cs = window.getComputedStyle(el);
    var styles = {};
    for (var i = 0; i < STYLES.length; i++) styles[STYLES[i]] = cs.getPropertyValue(STYLES[i]);
    var r = el.getBoundingClientRect();
    post({
      canopy: "picked",
      via: via,
      selector: selectorOf(el),
      html: String(el.outerHTML || "").slice(0, 2000),
      text: String(el.innerText || el.textContent || "").trim().slice(0, 300),
      path: location.pathname + location.search,
      styles: styles,
      rect: { x: Math.round(r.left), y: Math.round(r.top), width: Math.round(r.width), height: Math.round(r.height) }
    });
  }
  function click(e) {
    var el = target(e);
    swallow(e);
    if (!el) return;
    report(el, "click");
    stop();
  }
  // the element under the pointer, for the C and S keys: the copy keeps
  // picking, the picture stops it so its outline is out of the shot
  function hoveredVia(via) {
    if (!hovered || !hovered.isConnected) return;
    report(hovered, via);
    if (via === "shot") stop();
  }
  function key(e) {
    if (e.key === "Escape") {
      swallow(e);
      stop();
      post({ canopy: "pick-off" });
      return;
    }
    if (e.metaKey || e.ctrlKey || e.altKey) return;
    var k = String(e.key).toLowerCase();
    if (k !== "c" && k !== "s") return;
    swallow(e);
    hoveredVia(k === "c" ? "copy" : "shot");
  }
  function start() {
    if (on) return;
    on = true;
    window.addEventListener("mousemove", move, true);
    window.addEventListener("click", click, true);
    window.addEventListener("keydown", key, true);
    window.addEventListener("scroll", redraw, true);
    for (var i = 0; i < BLOCK.length; i++) window.addEventListener(BLOCK[i], swallow, true);
  }
  function stop() {
    if (!on) return;
    on = false;
    window.removeEventListener("mousemove", move, true);
    window.removeEventListener("click", click, true);
    window.removeEventListener("keydown", key, true);
    window.removeEventListener("scroll", redraw, true);
    for (var i = 0; i < BLOCK.length; i++) window.removeEventListener(BLOCK[i], swallow, true);
    if (box && box.parentNode) box.parentNode.removeChild(box);
    box = null;
    hovered = null;
  }
  window.addEventListener("message", function (e) {
    if (e.source !== window.parent) return;
    var d = e.data;
    if (d && typeof d === "object" && d.canopy === "marks" && Array.isArray(d.list)) {
      setMarks(d.list);
      return;
    }
    if (d && typeof d === "object" && d.canopy === "hovered") {
      if (on && (d.via === "copy" || d.via === "shot")) hoveredVia(d.via);
      return;
    }
    if (!d || typeof d !== "object" || d.canopy !== "pick") return;
    if (d.on === true) {
      origin = e.origin;
      start();
      post({ canopy: "pick-ready" });
    } else if (d.on === false) {
      stop();
    }
  });
})();
"##;

#[cfg(test)]
mod tests {
    use super::*;

    /// Decode the template literal in `src/core/pickscript.ts` so Rust and TS
    /// can never drift by a single byte.
    #[test]
    fn pick_script_matches_typescript_source_byte_for_byte() {
        let ts = include_str!("../../../../src/core/pickscript.ts");
        let marker = "export const PICK_SCRIPT = `";
        let start = ts.find(marker).expect("PICK_SCRIPT start") + marker.len();
        let rest = &ts[start..];
        let end = rest.rfind("`;").expect("PICK_SCRIPT end");
        let raw = &rest[..end];
        let evaluated = raw
            .replace("${PICK_HTML_MAX}", &PICK_HTML_MAX.to_string())
            .replace("${PICK_TEXT_MAX}", &PICK_TEXT_MAX.to_string())
            .replace(r"\\", r"\");
        assert_eq!(PICK_SCRIPT, evaluated);
        assert_eq!(PICK_TAG, format!(r#"<script src="{PICK_PATH}"></script>"#));
        assert!(!PICK_SCRIPT.contains("${"));
        assert!(PICK_SCRIPT.contains(r#"return "\\" + c;"#));
        assert!(PICK_SCRIPT.contains(r"split(/\s+/)"));
        assert!(PICK_SCRIPT.ends_with("})();\n"));
    }
}
