#!/usr/bin/env node
// Desktop input on Windows against real windows: where keys, clicks and
// captures land when dialogs open and close, ids go stale, or several Store
// apps share a process. It needs an interactive desktop, brings its own small
// windows (windows-input-fixture.ps1) to the front, and types only into them.
// Leave the keyboard and mouse alone while it runs.
//
//   node scripts/windows-input.test.mjs <path to leadhand.exe>
import { spawn, spawnSync } from "node:child_process";
import { createInterface } from "node:readline";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import assert from "node:assert/strict";

const binary = process.argv[2];
if (!binary || process.platform !== "win32") {
  console.error("usage (Windows only): node scripts/windows-input.test.mjs <leadhand.exe>");
  process.exit(2);
}
const fixture = fileURLToPath(new URL("windows-input-fixture.ps1", import.meta.url));
const scratch = mkdtempSync(join(tmpdir(), "leadhand-input-"));
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

/** A server of its own, so each check starts with no window targeted. */
function serve(policy = {}) {
  const file = join(scratch, `policy-${Math.random().toString(36).slice(2)}.json`);
  writeFileSync(file, JSON.stringify(policy));
  const child = spawn(binary, [], {
    stdio: ["pipe", "pipe", "ignore"],
    env: { ...process.env, COMPUTER_USE_BROWSER: "0", COMPUTER_USE_SPEED: "fastest", COMPUTER_USE_POLICY: file },
  });
  const pending = new Map();
  let next = 0;
  createInterface({ input: child.stdout }).on("line", (line) => {
    const message = JSON.parse(line);
    pending.get(message.id)?.(message);
    pending.delete(message.id);
  });
  const call = async (name, args = {}) => {
    const id = ++next;
    const reply = new Promise((resolve) => pending.set(id, resolve));
    child.stdin.write(`${JSON.stringify({ jsonrpc: "2.0", id, method: "tools/call", params: { name, arguments: args } })}\n`);
    const { result } = await reply;
    return { error: result.isError === true, text: result.content.filter((item) => item.type === "text").map((item) => item.text).join("\n") };
  };
  return { call, stop: () => child.stdin.end() };
}

const opened = new Set();
async function open(kind) {
  const child = spawn("powershell.exe", ["-NoProfile", "-STA", "-ExecutionPolicy", "Bypass", "-File", fixture, "-Kind", kind], { stdio: "ignore" });
  opened.add(child);
  return child;
}

const aux = serve();
const state = async (server, pid) => (await server.call("get_app_state", { app: String(pid) })).text;
const idOf = (text, role, name) => {
  const found = new RegExp(`\\[(e\\d+)\\] ${role} "${name}"`).exec(text);
  assert.ok(found, `no ${role} "${name}" in:\n${text}`);
  return found[1];
};
const value = (text, name) => new RegExp(`Edit "${name}" = "([^"]*)"`).exec(text)?.[1] ?? "";
const windows = async () => (await aux.call("list_windows")).text.split("\n");
const front = async () => /"([^"]*)" at/.exec((await windows()).find((line) => line.endsWith("front")) ?? "")?.[1];
const windowId = async (title) => Number(/^w(\d+)/.exec((await windows()).find((line) => line.includes(`"${title}"`)) ?? "")?.[1]);

let main;
let victim;
const checks = [];
const check = (name, run) => checks.push([name, run]);

/** The person's window in front, as it is while the agent works behind it. */
async function userIsElsewhere() {
  await aux.call("activate_app", { app: String(victim.pid) });
  await sleep(250);
  assert.equal(await front(), "LHVictim", "the window standing for the person's is in front");
}
const victimText = async () => value(await state(aux, victim.pid), "VBox");

check("type_text leaves a focused password field alone", async (s) => {
  const text = await state(s, main.pid);
  await s.call("click", { element_id: idOf(text, "Edit", "Secret") });
  const typed = await s.call("type_text", { text: "hunter2" });
  assert.match(typed.text, /password field, so nothing was typed/);
  assert.match(await state(s, main.pid), /secret length 0/);
});

check("the id of a button that is gone does not press its double", async (s) => {
  const text = await state(s, main.pid);
  const first = idOf(text, "Button", "Delete");
  await s.call("click", { element_id: idOf(text, "Button", "RemoveA") });
  await sleep(300);
  const pressed = await s.call("click", { element_id: first });
  assert.ok(pressed.error, pressed.text);
  assert.equal(value(await state(s, main.pid), "Log"), "");
});

check("keys go to the dialog the last keys opened", async (s) => {
  await userIsElsewhere();
  const app = String(main.pid);
  const ran = await s.call("run_steps", {
    steps: [
      { tool: "press_key", args: { app, key: "f", modifiers: ["ctrl"] } },
      { tool: "wait", args: { ms: 500 } },
      { tool: "type_text", args: { text: "foo" } },
    ],
  });
  assert.ok(!ran.error, ran.text);
  // And in a call of its own, with the person's window back in front.
  await userIsElsewhere();
  await s.call("type_text", { text: "bar" });
  const text = await state(s, main.pid);
  assert.equal(value(text, "FindBox"), "foobar", text);
  assert.equal(value(text, "Doc"), "");
});

check("a click behind an open dialog still takes the keys there", async (s) => {
  const app = String(main.pid);
  await s.call("press_key", { app, key: "f", modifiers: ["ctrl"] });
  await sleep(500);
  await userIsElsewhere();
  await s.call("click", { element_id: idOf(await state(s, main.pid), "Edit", "Doc") });
  await s.call("type_text", { text: "here" });
  assert.equal(value(await state(s, main.pid), "Doc"), "here");
});

check("keys go to a modal dialog, whose window takes none", async (s) => {
  await userIsElsewhere();
  await s.call("press_key", { app: String(main.pid), key: "k", modifiers: ["ctrl"] });
  await sleep(700);
  await userIsElsewhere();
  await s.call("type_text", { text: "yes" });
  assert.equal(value(await state(s, main.pid), "AskBox"), "yes");
});

check("keys never fall to the person's window when the target closed", async (s) => {
  await s.call("press_key", { app: String(main.pid), key: "f", modifiers: ["ctrl"] });
  await sleep(500);
  await s.call("click", { element_id: idOf(await state(s, main.pid), "Edit", "FindBox") });
  await aux.call("set_window", { window_id: await windowId("LHFind"), state: "close" });
  await userIsElsewhere();
  const pressed = await s.call("press_key", { key: "q" });
  assert.match(pressed.text, /in "LHMain"/);
  const closing = new Promise((resolve) => main.once("exit", resolve));
  await aux.call("quit_app", { app: String(main.pid) });
  await closing;
  await userIsElsewhere();
  const refused = await s.call("press_key", { key: "q" });
  assert.ok(refused.error && /has closed, so nothing was sent/.test(refused.text), refused.text);
  assert.equal(await victimText(), "");
});

check("set_value hands the foreground straight back", async (s) => {
  await userIsElsewhere();
  const text = await state(s, main.pid);
  const set = await s.call("set_value", { element_id: idOf(text, "Edit", "Doc"), value: "hello" });
  assert.match(set.text, /the field holds it/);
  await sleep(200);
  assert.equal(await front(), "LHVictim");
  // Keys that follow belong to the field just set.
  assert.match((await s.call("press_key", { key: "End" })).text, /in "LHMain"/);
});

check("set_value takes no foreground at all when the user forbids it", async () => {
  await userIsElsewhere();
  const s = serve({ foreground: "block" });
  try {
    const text = await state(s, main.pid);
    const set = await s.call("set_value", { element_id: idOf(text, "Edit", "Doc"), value: "quiet" });
    assert.match(set.text, /the field holds it/);
    assert.equal(await front(), "LHVictim");
  } finally {
    s.stop();
  }
});

check("Escape twice stops a run_steps list that holds the person's keys", async (s) => {
  await userIsElsewhere();
  const started = Date.now();
  const list = s.call("run_steps", {
    steps: [
      { tool: "press_key", args: { app: String(main.pid), key: "Tab" } },
      { tool: "wait", args: { seconds: 8 } },
    ],
  });
  await sleep(900);
  spawnSync("powershell.exe", ["-NoProfile", "-Command", `
    Add-Type -Namespace W -Name U -MemberDefinition '[DllImport("user32.dll")] public static extern void keybd_event(byte v,byte s,uint f,UIntPtr e);'
    1..2 | % { [W.U]::keybd_event(27,1,0,[UIntPtr]::Zero); Start-Sleep -m 80; [W.U]::keybd_event(27,1,2,[UIntPtr]::Zero); Start-Sleep -m 120 }`]);
  const ran = await list;
  assert.ok(ran.error && /stopped_by_user/.test(ran.text), ran.text);
  assert.ok(Date.now() - started < 7000, "it ended at once");
});

check("set_window and list_windows give the same frame", async (s) => {
  const id = await windowId("LHMain");
  const set = await s.call("set_window", { window_id: id, x: 640, y: 280, width: 500, height: 400 });
  assert.match(set.text, /\(640, 280\) 500×400/);
  assert.match((await windows()).find((line) => line.startsWith(`w${id} `)), /\(640, 280\) 500×400/);
});

check("wait_for gone ends when the app closes", async (s) => {
  const waiting = s.call("wait_for", { app: String(main.pid), query: "Delete", state: "gone", timeout_ms: 10000 });
  await sleep(700);
  main.kill();
  const gone = await waiting;
  assert.ok(!gone.error && /^gone after/.test(gone.text) && /no window open any more/.test(gone.text), gone.text);
});

check("a repeated key is reported whole", async (s) => {
  const pressed = await s.call("press_key", { app: String(main.pid), key: "s", repeat: 3 });
  assert.match(pressed.text, /^pressed s ×3 in /);
});

check("annotate refuses an arrow to nowhere and keeps what is up", async (s) => {
  const text = await state(s, main.pid);
  const annotations = [{ id: "a1", kind: "highlight", element_id: idOf(text, "Edit", "Doc") }, { kind: "highlight", element_id: idOf(text, "Edit", "Log") }];
  assert.match((await s.call("annotate", { annotations })).text, /a1 highlight .*a2 highlight/);
  const far = await s.call("annotate", { annotations: [{ kind: "arrow", x: 700, y: 400, to_x: 60000, to_y: 5000 }] });
  assert.ok(far.error && /not on any display, so nothing was drawn/.test(far.text), far.text);
  assert.match((await s.call("annotate", { clear: ["a1"] })).text, /1 on screen/);
});

check("an arrow goes when the window it points at closes", async (s) => {
  const from = idOf(await state(s, main.pid), "Edit", "Doc");
  const drawn = await s.call("annotate", { annotations: [{ kind: "arrow", element_id: from, to_x: 200, to_y: 570 }] });
  assert.match(drawn.text, /1 on screen/);
  victim.kill();
  await sleep(1500);
  assert.match((await s.call("annotate", { clear: ["all"] })).text, /nothing was removed — 0 on screen/);
});

check("a Store app is one window, ruled, captured and quit by its name", async (s) => {
  const launched = await s.call("launch_app", { app: "Calculator" });
  if (launched.error || !/Application Frame Host/.test(launched.text)) {
    console.log("     (no Calculator behind Application Frame Host here: skipped)");
    return;
  }
  const settings = await s.call("launch_app", { app: "Settings" });
  await sleep(1500);
  const blocked = serve({ apps: { Calcolatrice: "block" } });
  try {
    assert.match((await s.call("screenshot", { app: "Calculator", max_width: 100 })).text, /"Calcul|"Calcol/);
    assert.match((await s.call("activate_app", { app: "Calculator" })).text, /in front: "Calc/);
    for (const [tool, args] of [["get_app_state", {}], ["screenshot", {}], ["activate_app", {}], ["quit_app", {}]]) {
      const refused = await blocked.call(tool, { app: "Calculator", ...args });
      assert.ok(refused.error && /blocked by the user's Computer Use policy/.test(refused.text), `${tool}: ${refused.text}`);
    }
    assert.match((await blocked.call("list_windows")).text, /left out/);
    assert.match((await s.call("quit_app", { app: "Calcolatrice" })).text, /^quit /);
  } finally {
    blocked.stop();
    if (/^launched/.test(settings.text)) await s.call("quit_app", { app: "Settings" });
  }
});

let failed = 0;
try {
  for (const [name, run] of checks) {
    if (process.argv[3] && !name.includes(process.argv[3])) continue;
    main = await open("main");
    victim = await open("victim");
    const s = serve();
    try {
      for (let tries = 0; tries < 60 && !((await windowId("LHMain")) && (await windowId("LHVictim"))); tries++) await sleep(150);
      await run(s);
      console.log(`ok   ${name}`);
    } catch (error) {
      failed += 1;
      console.error(`FAIL ${name}\n     ${error.message.replace(/\n/g, "\n     ")}`);
    } finally {
      s.stop();
      for (const child of opened) child.kill();
      opened.clear();
      await sleep(300);
    }
  }
} finally {
  aux.stop();
  rmSync(scratch, { recursive: true, force: true });
}
if (failed) process.exitCode = 1;
else console.log("windows input OK");
