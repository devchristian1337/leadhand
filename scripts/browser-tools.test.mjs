#!/usr/bin/env node
// The 0.19 page tools in a real browser: headless Chrome for Testing, a
// throwaway profile, the extension from this checkout and a local test site.
// Handlers are called straight from the extension's service worker, so no
// server or native host is involved.
//
//   node scripts/browser-tools.test.mjs --chrome <Chrome for Testing binary>
import { spawn } from "node:child_process";
import http from "node:http";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import assert from "node:assert/strict";
import { fileURLToPath } from "node:url";

const at = process.argv.indexOf("--chrome");
const CHROME = at > 0 ? process.argv[at + 1] : process.env.CHROME;
if (!CHROME) {
  console.error("usage: node scripts/browser-tools.test.mjs --chrome <Chrome for Testing binary>");
  process.exit(2);
}
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const extDir = fs.mkdtempSync(path.join(os.tmpdir(), "cu-ext-"));
fs.cpSync(fileURLToPath(new URL("../chrome-extension", import.meta.url)), extDir, { recursive: true });
const profile = fs.mkdtempSync(path.join(os.tmpdir(), "cu-prof-"));
// Downloads land in a scratch folder, never the user's own Downloads.
const downloadDir = fs.mkdtempSync(path.join(os.tmpdir(), "cu-dl-"));
fs.mkdirSync(path.join(profile, "Default"), { recursive: true });
fs.writeFileSync(path.join(profile, "Default", "Preferences"),
  JSON.stringify({ download: { default_directory: downloadDir, prompt_for_download: false, directory_upgrade: true } }));

const PAGE_A = `<!doctype html><title>Probe A</title><body style="margin:0;font:16px sans-serif">
<h1>Probe page</h1>
<p id="loading">Loading…</p>
<button id="dbl" style="padding:20px">Double me</button> <span id="dblout">none</span>
<button id="ctx" style="padding:20px">Right me</button> <span id="ctxout">none</span>
<div style="display:flex;gap:40px;margin:20px">
  <div id="src" draggable="true" style="width:120px;height:60px;background:#cde" role="button" aria-label="Card A">Card A</div>
  <div id="dst" style="width:200px;height:120px;background:#eed" role="region" aria-label="Done column">Done column</div>
</div>
<p id="dropout">not dropped</p>
<a href="/file.txt" id="getfile">Get the report</a>
<button id="blobdl">Export CSV</button>
<div id="feed"></div>
<a href="/b" id="link">to page B</a>
<script>
  setTimeout(() => document.getElementById('loading').remove(), 900);
  setTimeout(() => { const p = document.createElement('p'); p.textContent = 'Results ready'; document.body.prepend(p); }, 1200);
  dbl.addEventListener('dblclick', () => dblout.textContent = 'double-clicked');
  ctx.addEventListener('contextmenu', (e) => { e.preventDefault(); ctxout.textContent = 'context-menu'; });
  src.addEventListener('dragstart', (e) => e.dataTransfer.setData('text/plain', 'card-a'));
  dst.addEventListener('dragover', (e) => e.preventDefault());
  dst.addEventListener('drop', (e) => { e.preventDefault(); dropout.textContent = 'dropped ' + e.dataTransfer.getData('text/plain'); });
  let n = 0; const more = () => { for (let i = 0; i < 30; i++) { const d = document.createElement('div'); d.textContent = 'Item ' + (++n); d.style.height = '40px'; feed.append(d); } };
  more(); addEventListener('scroll', () => { if (innerHeight + scrollY > document.body.scrollHeight - 200 && n < 150) more(); });
  console.log('hello log', 42); console.info('an info'); console.warn('a warning'); console.error('an error'); console.debug('dbg');
  blobdl.addEventListener('click', () => { const a = document.createElement('a'); a.href = URL.createObjectURL(new Blob(['a,b\\n1,2\\n'], { type: 'text/csv' })); a.download = 'export.csv'; document.body.append(a); a.click(); a.remove(); });
  fetch('/api/items?token=SECRET').then(r => r.json()).then(j => window.items = j);
</script></body>`;
const PAGE_B = `<!doctype html><title>Probe B</title><body><h1>Page B</h1></body>`;
// Thirty cards taller together than any window, each saying what is dragged where.
const cards = (html) => `<!doctype html><title>Cards</title><style>body{margin:0}.c{height:80px;width:300px}</style><div id="l"></div><script>
  window.log = [];
  for (let i = 0; i < 30; i++) {
    const c = document.createElement('div'); c.className = 'c'; c.tabIndex = 0; c.setAttribute('role', 'button'); c.textContent = 'Card ' + i; c.draggable = ${html};
    c.onmousedown = () => log.push('press ' + i); c.onmouseup = () => log.push('release ' + i);
    c.ondragstart = (e) => e.dataTransfer.setData('text/plain', String(i)); c.ondragover = (e) => e.preventDefault();
    c.ondrop = (e) => { e.preventDefault(); log.push('drop ' + e.dataTransfer.getData('text/plain') + ' on ' + i); };
    l.append(c);
  }
</script>`;
const PAGE_DRAFT = `<!doctype html><title>Draft</title><input aria-label="Name"><script>addEventListener('beforeunload', (e) => { e.preventDefault(); e.returnValue = 'x'; });</script>`;
const PAGE_OPENER = `<!doctype html><title>Opener</title><button onclick="window.open('/b?open')">Open</button><a href="/b?blank" target="_blank">Blank</a>
  <button onclick="window.open('/b?popup', 'p', 'width=300,height=300')">Popup</button>`;
const PAGE_EXPORTS = `<!doctype html><title>Exports</title><button onclick="location.href='/export'">Now</button>
  <button onclick="setTimeout(() => { location.href = '/export'; }, 3000)">Later</button><button onclick="window.open('/export')">New tab</button>`;
const server = http.createServer((req, res) => {
  if (req.url.startsWith("/export") && !req.url.startsWith("/exports")) { res.setHeader("content-type", "text/csv"); res.setHeader("content-disposition", 'attachment; filename="export-server.csv"'); return res.end("a,b\n"); }
  if (req.url.startsWith("/users-own")) { res.setHeader("content-type", "application/zip"); res.setHeader("content-disposition", 'attachment; filename="users-own.zip"'); return res.end("zip"); }
  if (req.url.startsWith("/file.txt")) { res.setHeader("content-type", "text/plain"); res.setHeader("content-disposition", 'attachment; filename="report.txt"'); return res.end("quarterly report\n"); }
  if (req.url.startsWith("/api/items")) { res.setHeader("content-type", "application/json"); return res.end(JSON.stringify({ items: [1, 2, 3], name: "probe" })); }
  res.setHeader("content-type", "text/html");
  const page = { "/draft": PAGE_DRAFT, "/cards": cards(false), "/cards-html": cards(true), "/exports": PAGE_EXPORTS, "/opener": PAGE_OPENER }[req.url];
  res.end(page ?? (req.url.startsWith("/b") ? PAGE_B : PAGE_A));
});
await new Promise((r) => server.listen(0, "127.0.0.1", r));
const base = `http://127.0.0.1:${server.address().port}`;

const chrome = spawn(CHROME, [`--user-data-dir=${profile}`, `--load-extension=${extDir}`, `--disable-extensions-except=${extDir}`,
  "--remote-debugging-port=0", "--use-mock-keychain", "--no-first-run", "--no-default-browser-check",
  "--disable-features=DisableLoadExtensionCommandLineSwitch", "--headless=new",
  ...(os.platform() === "linux" ? ["--no-sandbox"] : []), "about:blank"], { stdio: ["ignore", "ignore", "pipe"] });
let port;
for (let i = 0; i < 200 && !port; i++) { try { port = Number(fs.readFileSync(path.join(profile, "DevToolsActivePort"), "utf8").split("\n")[0]); } catch { await sleep(100); } }
if (!port) throw new Error("chrome did not start");

let sw;
for (let i = 0; i < 100 && !sw; i++) {
  const targets = await (await fetch(`http://127.0.0.1:${port}/json`)).json();
  sw = targets.find((t) => t.type === "service_worker" && t.url.includes("kgdolgnijopbghhomnblabjkmjhnoage"));
  if (!sw) await sleep(100);
}
if (!sw) throw new Error("no extension service worker");
const socket = new WebSocket(sw.webSocketDebuggerUrl);
await new Promise((r) => socket.addEventListener("open", r, { once: true }));
let id = 0;
const pending = new Map();
socket.addEventListener("message", (e) => { const m = JSON.parse(e.data); pending.get(m.id)?.(m); });
async function sweval(expression) {
  const n = ++id;
  const reply = new Promise((r) => pending.set(n, r));
  socket.send(JSON.stringify({ id: n, method: "Runtime.evaluate", params: { expression, awaitPromise: true, returnByValue: true } }));
  const m = await reply;
  if (m.result?.exceptionDetails) throw new Error(m.result.exceptionDetails.exception?.description ?? m.result.exceptionDetails.text);
  return m.result?.result?.value;
}
for (let i = 0; i < 100; i++) { try { if (await sweval("typeof handlers") === "object") break; } catch {} await sleep(100); }
const C = { clientId: "probe" };
const call = (cmd, params) => sweval(`handlers[${JSON.stringify(cmd)}](${JSON.stringify({ ...C, ...params })}).then(v => v, e => ({ error: e?.message ?? String(e), stack: String(e?.stack ?? "").slice(0, 400), raw: JSON.stringify(e) }))`);
const results = [];
const check = async (name, fn) => {
  try { await fn(); results.push(`PASS ${name}`); } catch (e) { results.push(`FAIL ${name}: ${e.message}`); }
};

const opened = await call("open_tab", { url: base + "/" });
const tabId = opened.tabId;
await sleep(500);

await check("text wait gone + appear on snapshot", async () => {
  const gone = await call("snapshot", { tabId, waitForTextGone: "loading…", waitTimeoutMs: 5000 });
  assert.equal(gone.readiness?.status, "met", JSON.stringify(gone.readiness));
  assert.equal(gone.readiness.condition, "text_gone");
  const appear = await call("snapshot", { tabId, waitForText: "results READY", waitTimeoutMs: 5000 });
  assert.equal(appear.readiness?.status, "met", JSON.stringify(appear.readiness));
  const timeout = await call("snapshot", { tabId, waitForText: "never there", waitTimeoutMs: 300 });
  assert.equal(timeout.readiness?.status, "timeout");
  const both = await call("snapshot", { tabId, waitForText: "a", waitForSelector: "b" });
  assert.match(both.error, /only one of/);
});

let snap;
await check("snapshot query", async () => {
  snap = await call("snapshot", { tabId, query: "double" });
  assert.ok(snap.elements.length >= 1, JSON.stringify(snap).slice(0, 400));
  assert.ok(snap.elements.every((e) => /double/i.test(e.label + e.tag)), JSON.stringify(snap.elements));
  assert.match(snap.note, /match "double"/);
});
const full = await call("snapshot", { tabId });
const idx = (re) => full.elements.find((e) => re.test(`${e.tag} ${e.label}`))?.i;

await check("double-click by index", async () => {
  const r = await call("click", { tabId, index: idx(/Double me/), clickCount: 2 });
  assert.ok(!r.error, r.error);
  assert.match(r.target, /double-click/);
  const v = await call("evaluate", { tabId, expression: "document.getElementById('dblout').textContent", evaluateAllowed: true });
  assert.match(v.text, /double-clicked/, v.text);
});
await check("right click by index", async () => {
  const r = await call("click", { tabId, index: idx(/Right me/), button: "right" });
  assert.ok(!r.error, r.error);
  const v = await call("evaluate", { tabId, expression: "ctxout.textContent", evaluateAllowed: true });
  assert.match(v.text, /context-menu/, v.text);
});
await check("evaluate gate, value, el, throw, timeout", async () => {
  const off = await call("evaluate", { tabId, expression: "1+1" });
  assert.match(off.error, /browser_evaluate is off/);
  const two = await call("evaluate", { tabId, expression: "({ a: 1 + 1, t: document.title })", evaluateAllowed: true });
  assert.match(two.text, /"a":2/);
  const el = await call("evaluate", { tabId, expression: "el.textContent.trim()", index: idx(/Double me/), evaluateAllowed: true });
  assert.match(el.text, /Double me/, el.text);
  const thrown = await call("evaluate", { tabId, expression: "(() => { throw new Error('boom') })()", evaluateAllowed: true });
  assert.match(thrown.error, /threw: Error: boom/);
  // timeout_ms bounds the wait for a promise, below and above what other commands get (6 s).
  const slow = await call("evaluate", { tabId, expression: "new Promise(r => setTimeout(r, 3000))", timeoutMs: 300, evaluateAllowed: true });
  assert.match(slow.error ?? slow.text, /gave no result within 300 ms/);
  const patient = await call("evaluate", { tabId, expression: "new Promise(r => setTimeout(() => r('late'), 7000))", timeoutMs: 10000, evaluateAllowed: true });
  assert.match(patient.text ?? patient.error, /^string: "late"/);
  const loop = await call("evaluate", { tabId, expression: "(() => { for (;;); })()", timeoutMs: 300, evaluateAllowed: true });
  assert.match(loop.error ?? loop.text, /still running after 300 ms \(timeout_ms\), so Chrome stopped it|gave no result within 300 ms/);
  const alive = await call("evaluate", { tabId, expression: "1 + 1", evaluateAllowed: true });
  assert.match(alive.text ?? alive.error, /number: 2/, "the loop was not stopped");
});
await check("drag and drop (HTML5)", async () => {
  const dst = JSON.parse((await call("evaluate", { tabId, expression: "(() => { dst.scrollIntoView({block:'center'}); const r = dst.getBoundingClientRect(); return { x: r.left + r.width/2, y: r.top + r.height/2 }; })()", evaluateAllowed: true })).text.replace(/^object: /, ""));
  const r = await call("drag", { tabId, fromIndex: idx(/Card A/), toX: dst.x, toY: dst.y });
  assert.ok(!r.error, r.error);
  const v = await call("evaluate", { tabId, expression: "dropout.textContent", evaluateAllowed: true });
  assert.match(v.text, /dropped card-a/, `${r.text} / ${v.text}`);
  results.push(`  drag: ${r.text}`);
});
await check("scroll down loads more, then to bottom/top", async () => {
  const before = await call("evaluate", { tabId, expression: "feed.children.length", evaluateAllowed: true });
  const r = await call("scroll", { tabId, direction: "down", amount: 20 });
  assert.ok(!r.error, r.error);
  assert.match(r.text, /the page is at \d+ of \d+ px/, r.text);
  const after = await call("evaluate", { tabId, expression: "feed.children.length", evaluateAllowed: true });
  results.push(`  scroll: ${r.text} (items ${before.text} → ${after.text})`);
  const bottom = await call("scroll", { tabId, to: "bottom" });
  assert.match(bottom.text, /at the bottom|grew/, bottom.text);
  results.push(`  bottom: ${bottom.text}`);
  const top = await call("scroll", { tabId, to: "top" });
  assert.match(top.text, /at the top/, top.text);
});
await check("console levels + pattern", async () => {
  const all = await call("console", { tabId });
  assert.ok(!all.error, all.error);
  for (const word of ["hello log 42", "an info", "a warning", "an error"]) assert.match(all.text, new RegExp(word), all.text);
  const warn = await call("console", { tabId, levels: ["warning"] });
  assert.match(warn.text, /a warning/);
  assert.doesNotMatch(warn.text, /an info/);
  const pat = await call("console", { tabId, pattern: "INFO" });
  assert.match(pat.text, /1 message/, pat.text);
  results.push("  console:\n    " + all.text.split("\n").join("\n    "));
});
await check("network list + body", async () => {
  const first = await call("network", { tabId });
  assert.ok(!first.error && first.text, "first: " + JSON.stringify(first));
  assert.match(first.text, /api\/items\?…/, first.text);
  results.push("  first: " + first.text.split("\n").length + " lines");
  assert.doesNotMatch(first.text, /SECRET/);
  await call("evaluate", { tabId, expression: "fetch('/api/items?token=SECRET2').then(r => r.text())", evaluateAllowed: true });
  await sleep(300);
  const second = await call("network", { tabId, filter: "api/items", types: ["fetch"] });
  const nid = second.text.split("\n").map((l) => l.split("  ")[0]).find((x) => /^n\d/.test(x));
  assert.ok(nid, second.text);
  const detail = await call("network", { tabId, requestId: nid, includeBody: true });
  assert.ok(detail.text, "detail: " + JSON.stringify(detail) + " second: " + second.text);
  assert.match(detail.text, /"name":"probe"/, detail.text);
  assert.doesNotMatch(detail.text, /SECRET2/);
  const early = await call("network", { tabId, requestId: "r0" });
  assert.match(early.error, /resource timing/);
  results.push("  network:\n    " + second.text.split("\n").join("\n    ") + "\n    " + detail.text.split("\n").join("\n    "));
});
await check("screenshot full page and element", async () => {
  const fullShot = await call("screenshot", { tabId, fullPage: true, maxWidth: 800 });
  assert.ok(fullShot.data && fullShot.cssHeight > 900, JSON.stringify({ ...fullShot, data: undefined }));
  assert.deepEqual(Object.keys(fullShot.clip), ["x", "y"]);
  const elShot = await call("screenshot", { tabId, index: idx(/Card A/) });
  assert.ok(elShot.data && Math.round(elShot.cssWidth) === 120 && Math.round(elShot.cssHeight) === 60 && elShot.clip, JSON.stringify({ ...elShot, data: undefined }));
  results.push("  element shot: " + JSON.stringify({ ...elShot, data: undefined }));
});
await check("navigate url, back, forward, reload, errors", async () => {
  const toB = await call("navigate", { tabId, url: base + "/b" });
  assert.ok(!toB.error, toB.error);
  await sleep(500);
  const back = await call("navigate", { tabId, action: "back" });
  assert.match(back.text ?? back.error, /went back in tab \d+ to http:\/\/127\.0\.0\.1:\d+\//);
  await sleep(500);
  const fwd = await call("navigate", { tabId, action: "forward" });
  assert.match(fwd.text ?? fwd.error, /went forward .*\/b/);
  await sleep(500);
  const again = await call("navigate", { tabId, action: "forward" });
  assert.match(again.error, /no later page/);
  const reload = await call("navigate", { tabId, action: "reload", returnState: true });
  assert.match(reload.text ?? reload.error, /reloaded tab/);
  const bad = await call("navigate", { tabId, action: "back", url: "http://x" });
  assert.match(bad.error, /url is only for action url/);
  const tab = await sweval(`chrome.tabs.get(${tabId}).then(t => t.url)`);
  assert.match(tab, /\/b$/);
});
await check("downloads: link by index, page-made blob by button, url, list", async () => {
  await call("navigate", { tabId, url: base + "/" });
  await sleep(800);
  const page = await call("snapshot", { tabId });
  const at = (re) => page.elements.find((e) => re.test(`${e.tag} ${e.label}`))?.i;
  const link = await call("download", { tabId, index: at(/Get the report/) });
  assert.ok(!link.error, link.error);
  assert.match(link.text, /downloaded report\.txt .* to .*report\.txt/, link.text);
  assert.equal(fs.readFileSync(link.path, "utf8"), "quarterly report\n");
  assert.ok(link.path.startsWith(downloadDir), link.path);
  const blob = await call("download", { tabId, index: at(/Export CSV/) });
  assert.ok(!blob.error, blob.error);
  assert.match(blob.text, /downloaded export.*\.csv/, blob.text);
  const named = await call("download", { tabId, url: base + "/file.txt", filename: "renamed.txt" });
  assert.match(named.text ?? named.error, /downloaded renamed\.txt/);
  const bad = await call("download", { tabId, url: base + "/file.txt", filename: "../escape.txt" });
  assert.match(bad.error, /plain file name/);
  const list = await call("list_downloads", {});
  assert.match(list.text, /downloads the agent started: 3/, list.text);
  results.push("  downloads:\n    " + list.text.split("\n").join("\n    "));
});
const openPage = async (path) => {
  const id = (await call("open_tab", { url: base + path })).tabId;
  await sleep(400);
  const page = await call("snapshot", { tabId: id });
  return { id, at: (re) => page.elements.find((e) => re.test(e.label))?.i };
};
for (const [path, how] of [["/cards", "mouse"], ["/cards-html", "drag and drop"]]) {
  await check(`drag onto a target out of view presses the element asked for (${how})`, async () => {
    const { id } = await openPage(path);
    const height = await sweval(`evaluateValue(${id}, "innerHeight", "no height")`);
    // The first card that has to be scrolled to, and one too far to share the window with card 3.
    const near = Math.ceil(height / 80);
    const r = await call("drag", { tabId: id, fromIndex: 3, toIndex: near });
    assert.match(r.text ?? r.error, new RegExp(`^dragged \\[3\\].* to \\[${near}\\].*\\(${how}`));
    const log = await sweval(`evaluateValue(${id}, "log.join()", "no log")`);
    assert.equal(log, how === "mouse" ? `press 3,release ${near}` : `press 3,drop 3 on ${near},release ${near}`);
    const far = await call("drag", { tabId: id, fromIndex: 3, toIndex: 29 });
    assert.match(far.error ?? far.text, /^not dragged: \[3\].*Nothing was pressed/);
    assert.equal(await sweval(`evaluateValue(${id}, "log.join()", "no log")`), log, "something was pressed");
    await call("close_tab", { tabId: id });
  });
}
await check("a page that asks before leaving: navigate, close, stay, close all, leave", async () => {
  const { id } = await openPage("/draft");
  await call("click", { tabId: id, index: 0 });
  await call("type", { tabId: id, text: "draft" });
  for (const params of [{ url: base + "/b" }, { action: "reload" }]) {
    const left = await call("navigate", { tabId: id, ...params });
    assert.match(left.error ?? left.text, /^tab \d+ has not left .*\/draft: .*beforeunload dialog d\d+/);
    const stay = await call("handle_dialog", { tabId: id, action: "dismiss" });
    assert.ok(!stay.error, stay.error);
  }
  const closed = await call("close_tab", { tabId: id });
  assert.match(closed.error ?? "closed", /is still open and still this task's: .*browser_handle_dialog/);
  await call("handle_dialog", { tabId: id, action: "dismiss" });
  const other = (await call("open_tab", { url: base + "/b", clientId: "probe" })).tabId;
  const all = await call("close_all_tabs", {});
  assert.match(all.error ?? "closed", new RegExp(`1 agent tab is still open and still this task's: tab ${id} "Draft"`));
  assert.equal(await sweval(`chrome.tabs.get(${other}).then(() => "open", () => "closed")`), "closed");
  const leave = await call("handle_dialog", { tabId: id, action: "accept" });
  assert.ok(!leave.error, leave.error);
  await sleep(300);
  assert.equal(await sweval(`chrome.tabs.get(${id}).then(() => "open", () => "closed")`), "closed");
  assert.match((await call("snapshot", { tabId: id })).error, /closed by browser_close_all_tabs/);
});
await check("the user's own tabs are closed when asked for: all but one, the pinned one and other windows aside", async () => {
  const make = (path, more = "") => sweval(`chrome.tabs.create({ url: ${JSON.stringify(base)} + "${path}", windowId: self.testWindow${more} }).then((tab) => tab.id)`);
  const keep = await sweval(`chrome.windows.create({ url: ${JSON.stringify(base)} + "/b", focused: false }).then((w) => { self.testWindow = w.id; return w.tabs[0].id; })`);
  const pinned = await make("/b", ", pinned: true");
  const [one, two] = [await make("/b"), await make("/cards")];
  const before = await sweval(`chrome.tabs.query({}).then((all) => all.filter((tab) => tab.windowId !== self.testWindow).length)`);
  const wrong = await call("close_user_tabs", { exceptTabIds: [keep, 1] });
  assert.match(wrong.error, /nothing was closed/);
  const done = await call("close_user_tabs", { exceptTabIds: [keep] });
  assert.ok(!done.error, done.error);
  const ids = (rows) => rows.map((row) => row.tabId).sort((a, b) => a - b);
  assert.deepEqual(ids(done.closed), [one, two].sort((a, b) => a - b));
  assert.deepEqual(ids(done.left), [keep, pinned].sort((a, b) => a - b));
  assert.deepEqual(ids(await sweval(`chrome.tabs.query({ windowId: self.testWindow }).then((all) => all.map((tab) => ({ tabId: tab.id })))`)), ids(done.left));
  assert.equal(await sweval(`chrome.tabs.query({}).then((all) => all.filter((tab) => tab.windowId !== self.testWindow).length)`), before);
  // By name it takes the pinned one too, and the window goes with its last.
  const rest = await call("close_user_tabs", { tabIds: [pinned, keep] });
  assert.equal(rest.closed.length, 2, JSON.stringify(rest));
  assert.deepEqual(rest.left, []);
});
await check("a download by button is this tab's own, and takes the name asked for", async () => {
  const { id, at } = await openPage("/exports");
  const named = await call("download", { tabId: id, index: at(/^Now/), filename: "march.csv" });
  assert.match(named.text ?? named.error, /^downloaded march\.csv/);
  const tab = await call("download", { tabId: id, index: at(/^New tab/) });
  assert.match(tab.text ?? tab.error, /^downloaded export-server.*\.csv/);
  const pending = call("download", { tabId: id, index: at(/^Later/), filename: "april.csv" });
  await sleep(1500);
  const theirs = await sweval(`chrome.downloads.download({ url: ${JSON.stringify(base + "/users-own")} })`);
  const later = await pending;
  assert.match(later.text ?? later.error, /^downloaded april\.csv/);
  const user = await sweval(`chrome.downloads.search({ id: ${theirs} }).then(([d]) => d && [d.state, d.filename].join(" "))`);
  assert.match(user ?? "gone", /^complete .*users-own\.zip$/);
});
await check("tabs a background tab's clicks open are the task's, and go with it", async () => {
  const { id, at } = await openPage("/opener");
  assert.equal(await sweval(`chrome.tabs.get(${id}).then((tab) => tab.active)`), false, "the agent's tab is in the background");
  const children = [];
  for (const label of [/^Open/, /^Blank/, /^Popup/]) {
    const before = await sweval("chrome.tabs.query({}).then((all) => all.map((tab) => tab.id))");
    const clicked = await call("click", { tabId: id, index: at(label) });
    assert.ok(!clicked.error, clicked.error);
    await sleep(500);
    const opened = (await sweval("chrome.tabs.query({}).then((all) => all.map((tab) => tab.id))")).filter((tab) => !before.includes(tab));
    assert.equal(opened.length, 1, `${label} opened a tab`);
    children.push(opened[0]);
  }
  const listed = (await call("list_tabs", {})).tabs.map((tab) => tab.tabId);
  assert.ok(children.every((child) => listed.includes(child)), `${children} in ${listed}`);
  await call("close_all_tabs", {});
  const left = await sweval("chrome.tabs.query({}).then((all) => all.map((tab) => tab.id))");
  assert.ok(!children.some((child) => left.includes(child)), "cleanup closed them");
});
await check("click count / button validation", async () => {
  const { id: tabId } = await openPage("/b");
  const r = await call("click", { tabId, x: 10, y: 10, clickCount: 4 });
  assert.match(r.error, /click_count must be 1, 2 or 3/);
  const b = await call("click", { tabId, x: 10, y: 10, button: "side" });
  assert.match(b.error, /button must be/);
});

console.log(results.join("\n"));
socket.close();
chrome.kill();
server.close();
try { fs.rmSync(profile, { recursive: true, force: true }); } catch {}
try { fs.rmSync(downloadDir, { recursive: true, force: true }); } catch {}
fs.rmSync(extDir, { recursive: true, force: true });
process.exit(results.some((r) => r.startsWith("FAIL")) ? 1 : 0);
