(function () {
  "use strict";
  var doc = document, root = doc.documentElement;
  var params = new URLSearchParams(location.search);
  var q = params.get("node") ? "?node=" + encodeURIComponent(params.get("node")) : "";
  var esc = function (s) { return String(s == null ? "" : s).replace(/[&<>"]/g, function (c) { return { "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" }[c]; }); };

  var PAGES = [
    ["Trade", "index.html", "trade", "Trade", '<path d="M6.5 16V4.5M3.5 7.5l3-3 3 3M13.5 4v11.5M10.5 12.5l3 3 3-3"/>'],
    ["Portfolio", "portfolio.html", "portfolio", "Portfolio", '<path d="M3 16.5V10M8 16.5V4.5M13 16.5V8M17.5 16.5v-4"/>'],
    ["Pool", "pool.html", "pool", "Pool", '<path d="M10 2.8c2.6 3.1 5 5.6 5 8.6a5 5 0 0 1-10 0c0-3 2.4-5.5 5-8.600z"/><path d="M7.6 12a2.6 2.6 0 0 0 2 2.3"/>'],
    ["Receipts", "receipts.html", "receipts", "Receipts", '<path d="M5 2.800h10v14.400l-2.5-1.6-2.5 1.6-2.5-1.600L5 17.200z"/><path d="M7.8 9.200l1.7 1.7 3-3.3"/>'],
    ["Proofs", "proofs.html", "proofs", "Proofs", '<path d="M10 2.300l6 2.300v4.800c0 3.7-2.5 6.4-6 7.9-3.5-1.5-6-4.2-6-7.900V4.600z"/><path d="M7.3 9.900l1.9 1.9 3.5-3.8"/>'],
    ["Docs", "docs.html", "docs", "Docs", '<path d="M4 4.200c2.2-.7 4.3-.5 6 .8 1.7-1.3 3.8-1.5 6-.8v11c-2.2-.7-4.3-.5-6 .8-1.7-1.3-3.8-1.5-6-.8z"/><path d="M10 5v11"/>'],
  ];
  var TAGLINE = { portfolio: "Account equity & margin", pool: "Protocol liquidity & vaults", receipts: "Every fill, with its proof", proofs: "Validity proofs & L1 settlement", docs: "Protocol specification" };
  var page = doc.body.dataset.page || "";
  var cache = {};
  try { cache = JSON.parse(localStorage.getItem("nd.shell") || "{}") || {}; } catch (e) {}
  var seed = null;
  try { seed = localStorage.getItem("nd.seed"); } catch (e) {}
  var who = cache.who && seed && cache.who.seed === seed.slice(0, 16) ? cache.who : null;

  var LOGO = '<svg aria-hidden="true" width="20" height="20" viewBox="0 0 24 24" fill="none"><path d="M5.5 15V11.5a6.5 6.5 0 0 1 13 0V15" stroke="var(--accent)" stroke-width="4.5"/><path d="M5.5 21.5V17M18.5 21.5V17" stroke="var(--ink)" stroke-width="4.5"/></svg>';

  var nav = PAGES.map(function (p) {
    return '<a href="' + p[1] + q + '" data-k="' + p[2] + '"' + (p[2] === page ? ' aria-current="page"' : "") + ">" + p[0] + "</a>";
  }).join("");

  var title = (PAGES.filter(function (p) { return p[2] === page; })[0] || PAGES[1])[0];
  var right = page === "docs"
    ? '<a class="ab-pri" href="index.html' + q + '">Open terminal</a>'
    : '<span class="sh-pill"><span class="ab-dot" aria-hidden="true"></span>Testnet</span>' +
      '<button type="button" class="ab-pri" id="faucet" aria-haspopup="true" aria-expanded="false" aria-controls="dep-pop" title="Deposit test USDC">Deposit</button>' +
      '<button type="button" class="ab-ghost" id="acct-btn" aria-haspopup="true" aria-expanded="false" aria-controls="acct-menu">' +
        '<span class="av" aria-hidden="true">A</span><span id="acct-name">' + (who ? "Account #" + esc(who.account) : "No account") + '</span><span class="m dim" id="acct-key">' + (who ? esc(who.key) : "") + "</span>" +
      "</button>";
  var html =
    '<header class="sh-top" id="top">' +
      '<a class="sh-logo" href="index.html' + q + '" aria-label="Neodymium: Trade">' + LOGO + "<span>neodymium</span></a>" +
      '<nav class="sh-nav" aria-label="Primary">' + nav + "</nav>" +
      '<div class="sh-title"><b>' + esc(title) + "</b><span>" + esc(TAGLINE[page] || "") + "</span></div>" +
    "</header>" +
    '<div class="sh-right" id="topright">' + right + "</div>" +
    '<footer class="sh-status" id="status" aria-label="Node status">' + (cache["status:" + page] || (page === "docs" ? "<span>Neodymium specification v1.0</span>" : '<span class="st-conn wait"><i aria-hidden="true"></i>Connecting</span>')) + "</footer>" +
    '<nav class="sh-tabbar" aria-label="Primary">' + PAGES.map(function (p) {
      return '<a href="' + p[1] + q + '"' + (p[2] === page ? ' aria-current="page"' : "") + '><svg aria-hidden="true" width="18" height="18" viewBox="0 0 20 20" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round">' + p[4] + "</svg>" + p[3] + "</a>";
    }).join("") + "</nav>";
  doc.currentScript.insertAdjacentHTML("afterend", html);
  root.classList.add("nd-pages");
  window.ND_SHELL = { pages: PAGES, page: page, q: q };

  var isTrade = function (url) { try { var p = new URL(url, location.href).pathname; return /(^|\/)(index\.html)?$/.test(p); } catch (e) { return false; } };
  addEventListener("pagereveal", function (e) {
    if (!e.viewTransition) return;
    var from = window.navigation && navigation.activation && navigation.activation.from ? navigation.activation.from.url : "";
    if (!from || isTrade(from)) root.classList.add("vt-whole");
    var done = function () { root.classList.remove("vt-whole"); };
    e.viewTransition.finished.then(done, done);
  });
  addEventListener("pageswap", function (e) {
    if (!e.viewTransition) return;
    var to = e.activation && e.activation.entry ? e.activation.entry.url : "";
    if (!to || isTrade(to)) root.classList.add("vt-whole");
  });
})();
