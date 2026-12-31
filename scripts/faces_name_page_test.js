// SPDX-License-Identifier: Apache-2.0
// Drives the review page in headless Chrome through the DevTools protocol, the way a user would.
// Usage: node scripts/faces_name_page_test.js <page.html> <work dir> [chrome binary]
"use strict";
const fs = require("fs");
const path = require("path");
const { spawn } = require("child_process");

const page = path.resolve(process.argv[2]);
const work = path.resolve(process.argv[3] || path.dirname(page));
const chrome = process.argv[4] || process.env.CHROME || "/usr/bin/google-chrome";
const downloads = path.join(work, "downloads");
fs.mkdirSync(downloads, { recursive: true });
const port = 9300 + Math.floor(Math.random() * 500);
let failures = 0;
function check(name, ok, detail) {
  console.log((ok ? "PASS" : "FAIL") + " browser: " + name + (detail ? ": " + detail : ""));
  if (!ok) failures++;
}
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function main() {
  const proc = spawn(chrome, ["--headless=new", "--disable-gpu", "--no-first-run", "--no-default-browser-check",
    "--user-data-dir=" + path.join(work, "chrome-profile"), "--remote-debugging-port=" + port, "about:blank"], { stdio: "ignore" });
  let targets;
  for (let i = 0; i < 50; i++) {
    try { targets = await (await fetch("http://127.0.0.1:" + port + "/json")).json(); break; } catch (e) { await sleep(200); }
  }
  const target = targets.find((t) => t.type === "page");
  const ws = new WebSocket(target.webSocketDebuggerUrl);
  await new Promise((r) => (ws.onopen = r));
  let id = 0;
  const pending = {};
  ws.onmessage = (m) => { const d = JSON.parse(m.data); if (d.id && pending[d.id]) { pending[d.id](d); delete pending[d.id]; } };
  const send = (method, params) => new Promise((r) => { const i = ++id; pending[i] = r; ws.send(JSON.stringify({ id: i, method, params: params || {} })); });
  const evaluate = async (expr) => {
    const r = await send("Runtime.evaluate", { expression: expr, returnByValue: true, awaitPromise: true });
    if (r.result.exceptionDetails) throw new Error(JSON.stringify(r.result.exceptionDetails).slice(0, 400));
    return r.result.result.value;
  };
  const key = async (k, code, vk) => {
    await send("Input.dispatchKeyEvent", { type: "keyDown", key: k, code: code, windowsVirtualKeyCode: vk });
    await send("Input.dispatchKeyEvent", { type: "keyUp", key: k, code: code, windowsVirtualKeyCode: vk });
    await sleep(80);
  };
  const typeText = async (text) => { for (const ch of text) { await send("Input.dispatchKeyEvent", { type: "char", text: ch }); } await sleep(120); };
  const shot = async (name) => { const r = await send("Page.captureScreenshot", { format: "png" }); fs.writeFileSync(path.join(work, name), Buffer.from(r.result.data, "base64")); };

  await send("Page.enable");
  await send("Browser.setDownloadBehavior", { behavior: "allow", downloadPath: downloads });
  await send("Emulation.setDeviceMetricsOverride", { width: 1200, height: 1000, deviceScaleFactor: 1, mobile: false });
  await send("Page.navigate", { url: "file://" + page });
  await sleep(1200);

  const entries = () => evaluate("shownEntries().map(e => ({key:e.key, ids:e.units.map(i => units[i].id), done: entryDone(e)}))");
  let es = await entries();
  check("page loads with entries", es.length > 0, es.map((e) => e.ids.join("+")).join(" | "));
  const linked = es.find((e) => e.ids.length > 1);
  check("some entry links groups", !!linked);

  // Download without a reviewer name is refused.
  await evaluate("state.reviewer=''; document.getElementById('reviewer').value=''; document.getElementById('download').click()");
  await sleep(300);
  check("download asks for the reviewer's name", (await evaluate("document.getElementById('notice').textContent")).includes("your name"));
  await evaluate("document.getElementById('reviewer').value='Reviewer A'; document.getElementById('reviewer').dispatchEvent(new Event('input'))");

  // Type a partial name with words out of order into the first entry and press Enter.
  const firstKey = (await evaluate("[...document.querySelectorAll('.entry')].filter(d => !d.hidden)[0].dataset.key"));
  const firstIds = es.find((e) => e.key === firstKey).ids;
  await evaluate("(() => { const q = [...document.querySelectorAll('.entry')].filter(d => !d.hidden)[0].querySelector('.q'); q.focus(); })()");
  await typeText("samp alex");
  const listText = await evaluate("[...document.querySelectorAll('.entry')].filter(d => !d.hidden)[0].querySelector('.list').innerText");
  check("search matches partial words in any order", /Alex Sample/.test(listText), listText.replace(/\n/g, " | "));
  await shot("1-search.png");
  await key("Enter", "Enter", 13);
  await sleep(300);
  let labels = await evaluate("JSON.stringify(state.labels)");
  const lab = JSON.parse(labels);
  check("Enter picks the highlighted match for every group in the entry", firstIds.every((u) => lab[u] && lab[u].status === "confirmed" && lab[u].roster_id), labels);
  check("finished entry is hidden", !(await evaluate("[...document.querySelectorAll('.entry')].filter(d => !d.hidden).some(d => d.dataset.key === " + JSON.stringify(firstKey) + ")")));

  // Suggestion appears for a similar group and brings it up next.
  const sugText = await evaluate("(() => { const d = [...document.querySelectorAll('.entry')].filter(x => !x.hidden)[0]; const b = d.querySelector('.accept'); return b ? b.innerText : ''; })()");
  check("a suggestion is offered with one click", /^Yes, /.test(sugText), sugText);
  await shot("2-suggestion.png");
  if (sugText) {
    await evaluate("[...document.querySelectorAll('.entry')].filter(x => !x.hidden)[0].querySelector('.accept').click()");
    await sleep(300);
  }

  // Exclude one linked group with "Not this person".
  es = await entries();
  const link = es.find((e) => e.ids.length > 1 && !e.done);
  if (link) {
    const before = es.length;
    await evaluate("document.querySelector('.separate[data-unit=\"" + link.ids[0] + "\"]').click()");
    await sleep(300);
    es = await entries();
    check("Not this person moves a linked group to its own entry", es.length === before + 1 && es.some((e) => e.ids.length === 1 && e.ids[0] === link.ids[0]), es.map((e) => e.ids.join("+")).join(" | "));
  } else {
    check("Not this person moves a linked group to its own entry", false, "no open linked entry");
  }
  await shot("3-separated.png");

  // Skip one entry, then show finished and change it.
  await evaluate("(() => { const d = [...document.querySelectorAll('.entry')].filter(x => !x.hidden)[0]; d.querySelector('.skip').click(); })()");
  await sleep(200);
  await evaluate("document.getElementById('showDone').click()");
  await sleep(200);
  const changeCount = await evaluate("document.querySelectorAll('.change').length");
  check("finished entries can be shown and changed", changeCount > 0, "change buttons=" + changeCount);
  await evaluate("document.getElementById('showDone').click()");

  await evaluate("document.getElementById('download').click()");
  let file = null;
  for (let i = 0; i < 30 && !file; i++) { await sleep(200); const f = fs.readdirSync(downloads).find((n) => n.endsWith(".json")); if (f) file = path.join(downloads, f); }
  check("labels file downloaded", !!file, file || "");
  if (file) {
    const d = JSON.parse(fs.readFileSync(file, "utf8"));
    const conf = d.labels.filter((l) => l.status === "confirmed");
    check("downloaded confirmed labels carry the reviewer", conf.length > 0 && conf.every((l) => l.confirmed_by === "Reviewer A"), "confirmed=" + conf.length);
    fs.copyFileSync(file, path.join(work, "face-labels.json"));
  }
  await evaluate("document.getElementById('showDone').click()");
  await shot("4-finished.png");
  ws.close();
  proc.kill();
  console.log(failures ? "BROWSER_TEST_FAILED" : "BROWSER_TEST_OK");
  process.exit(failures ? 1 : 0);
}
main().catch((e) => { console.log("FAIL browser: " + e.message); process.exit(1); });
