// slopsearch: the few client-side bits HTMX does not cover. No inline
// handlers (the CSP forbids them): everything hangs off data- attributes,
// delegated from document so swapped-in fragments work too.
(function () {
  "use strict";

  // "/" focuses the search box from anywhere, unless typing in a field.
  document.addEventListener("keydown", function (e) {
    if (e.key !== "/" || e.ctrlKey || e.metaKey || e.altKey) return;
    var t = e.target;
    if (t && (t.isContentEditable || /^(INPUT|TEXTAREA|SELECT)$/.test(t.tagName))) return;
    var box = document.querySelector("[data-search-input]");
    if (!box) return;
    e.preventDefault();
    box.focus();
    box.select();
  });

  // Results keyboard (decision 10): j/k move between results, Enter opens
  // (native, the focus is on the link), Esc leaves the search box. Not on
  // touch-only devices, which have no keyboard to speak of.
  if (!window.matchMedia("(hover: none) and (pointer: coarse)").matches) {
    document.addEventListener("keydown", function (e) {
      var t = e.target;
      if (e.key === "Escape" && t && t.matches && t.matches("[data-search-input]")) {
        t.blur();
        return;
      }
      if ((e.key !== "j" && e.key !== "k") || e.ctrlKey || e.metaKey || e.altKey) return;
      if (t && (t.isContentEditable || /^(INPUT|TEXTAREA|SELECT)$/.test(t.tagName))) return;
      var links = Array.prototype.slice.call(document.querySelectorAll(".result-title a"));
      if (!links.length) return;
      e.preventDefault();
      var i = links.indexOf(document.activeElement);
      if (i < 0) {
        var r = document.activeElement && document.activeElement.closest && document.activeElement.closest(".result");
        i = r ? links.indexOf(r.querySelector(".result-title a")) : -1;
      }
      var next = e.key === "j" ? Math.min(i + 1, links.length - 1) : Math.max(i - 1, 0);
      if (i < 0) next = 0;
      links[next].focus();
      links[next].scrollIntoView({ block: "nearest" });
    });
  }

  // <button data-copy="#selector">: copy that element's text.
  document.addEventListener("click", function (e) {
    var btn = e.target.closest("[data-copy]");
    if (!btn) return;
    var src = document.querySelector(btn.getAttribute("data-copy"));
    if (!src || !navigator.clipboard) return;
    navigator.clipboard.writeText(src.textContent.trim()).then(function () {
      var old = btn.textContent;
      btn.textContent = "Copied";
      setTimeout(function () { btn.textContent = old; }, 1200);
    });
  });

  // <form data-confirm="Question?">: ask before submitting. Capture phase:
  // the body is hx-boost and HTMX's submit listener sits on the form, so a
  // bubbling listener would run after HTMX had already sent the request.
  document.addEventListener("submit", function (e) {
    var form = e.target;
    if (form.matches && form.matches("form[data-confirm]") && !window.confirm(form.getAttribute("data-confirm"))) {
      e.preventDefault();
      e.stopPropagation();
    }
  }, true);

  // Clear the flash box when a new request starts, so old errors do not linger.
  document.addEventListener("htmx:beforeRequest", function () {
    var f = document.getElementById("flash");
    if (f) f.innerHTML = "";
  });

  // A boosted swap keeps <html> as it was; carry the theme over from the
  // response, so saving a theme applies at once.
  document.addEventListener("htmx:beforeSwap", function (e) {
    var xhr = e.detail.xhr;
    if (!xhr || !xhr.responseText) return;
    var m = /<html[^>]*data-theme="(auto|light|dark)"/.exec(xhr.responseText.slice(0, 400));
    if (m) document.documentElement.setAttribute("data-theme", m[1]);
  });

  // AI answer cards: <section data-stream="/answer/..."> opens an event
  // stream. The server sends `answer` (sanitized HTML of the answer so
  // far, rendered server-side), `status` (a short line such as
  // "Thinking..."), `meta` (the cache age), then `end` or `fail`.
  var streams = [];
  function startStreams(root) {
    if (!window.EventSource) return;
    var cards = (root || document).querySelectorAll("[data-stream]:not([data-started])");
    Array.prototype.forEach.call(cards, function (card) {
      card.setAttribute("data-started", "");
      var body = card.querySelector("[data-answer]");
      var status = card.querySelector("[data-status]");
      var meta = card.querySelector("[data-meta]");
      var es = new EventSource(card.getAttribute("data-stream"));
      streams.push(es);
      var done = function (state) {
        es.close();
        card.setAttribute("data-state", state);
        if (status) status.textContent = "";
      };
      es.addEventListener("answer", function (e) {
        body.innerHTML = e.data;
        card.setAttribute("data-state", "writing");
        if (status) status.textContent = "";
      });
      es.addEventListener("status", function (e) { if (status) status.textContent = e.data; });
      es.addEventListener("meta", function (e) { if (meta) meta.textContent = e.data; });
      es.addEventListener("end", function () { done("done"); });
      es.addEventListener("fail", function (e) {
        if (status) status.textContent = "";
        var p = document.createElement("p");
        p.className = "ai-fail";
        p.textContent = e.data;
        if (!body.textContent.trim()) body.innerHTML = "";
        body.appendChild(p);
        done("failed");
      });
      // A dropped connection would make EventSource retry and start over.
      es.onerror = function () { if (es.readyState !== EventSource.OPEN) done("failed"); };
    });
  }
  document.addEventListener("DOMContentLoaded", function () { startStreams(document); });
  document.addEventListener("htmx:load", function (e) { startStreams(e.detail.elt.parentNode || document); });
  // Leaving the page (a boosted navigation swaps the body): stop listening.
  document.addEventListener("htmx:beforeSwap", function (e) {
    if (e.detail.target !== document.body) return;
    streams.forEach(function (es) { es.close(); });
    streams = [];
  });
})();
