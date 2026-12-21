#!/usr/bin/env node
// type_text on Linux against real GTK windows (linux-input-fixture.py): what
// ends up in the field, and whether a line break is the Return key. Needs an X
// display with a window manager, xmodmap, a session bus with AT-SPI, and GTK 3
// for Python; under CI:
//
//   dbus-run-session -- xvfb-run -a sh -c 'openbox & exec node scripts/linux-input.test.mjs <leadhand>'
import { execFileSync, spawn } from "node:child_process";
import { createInterface } from "node:readline";
import { fileURLToPath } from "node:url";
import assert from "node:assert/strict";

const binary = process.argv[2];
if (!binary || process.platform !== "linux") {
  console.error("usage (Linux only): node scripts/linux-input.test.mjs <leadhand>");
  process.exit(2);
}
const fixture = fileURLToPath(new URL("linux-input-fixture.py", import.meta.url));
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

const server = spawn(binary, [], { stdio: ["pipe", "pipe", "inherit"], env: { ...process.env, COMPUTER_USE_BROWSER: "0" } });
const pending = new Map();
createInterface({ input: server.stdout }).on("line", (line) => {
  const message = JSON.parse(line);
  pending.get(message.id)?.(message);
  pending.delete(message.id);
});
let next = 0;
const call = async (name, args = {}) => {
  const id = ++next;
  const reply = new Promise((resolve) => pending.set(id, resolve));
  server.stdin.write(`${JSON.stringify({ jsonrpc: "2.0", id, method: "tools/call", params: { name, arguments: args } })}\n`);
  const { result } = await reply;
  return { error: result.isError === true, text: result.content.map((item) => item.text ?? "").join("\n") };
};

const layout = execFileSync("xmodmap", ["-pke"], { encoding: "utf8" });
let main;
let other;
const state = async () => (await call("get_app_state", { app: String(main.pid) })).text;
const idOf = (text, name) => {
  const found = new RegExp(`\\[(e\\d+)\\] \\w+ "${name}"`).exec(text);
  assert.ok(found, `no "${name}" in:\n${text}`);
  return found[1];
};
/** The person's window in front, as it is while the agent works. */
async function userIsElsewhere() {
  await call("activate_app", { app: String(other.pid) });
  await sleep(400);
}
const type = async (name, text) => call("type_text", { element_id: idOf(await state(), name), text });

const checks = [
  ["a line break submits a one-line field named by its id", async () => {
    await userIsElsewhere();
    const typed = await type("Query", "perché\n");
    assert.ok(!typed.error, typed.text);
    await sleep(300);
    const after = await state();
    assert.match(after, /sent: perché/);
    assert.doesNotMatch((await call("get_app_state", { app: String(other.pid) })).text, /other: [^"]/, "nothing went to the person's window");
  }],
  ["what the field held is kept, not replaced", async () => {
    await type("Query", "one ");
    await userIsElsewhere();
    const typed = await type("Query", "two\n");
    assert.ok(!typed.error, typed.text);
    await sleep(300);
    assert.match(await state(), /sent: one two/);
  }],
  ["line breaks in a text view are its lines", async () => {
    await userIsElsewhere();
    const typed = await type("Notes", "a\r\nb\n\nc");
    assert.ok(!typed.error, typed.text);
    await sleep(300);
    assert.match(await state(), /notes: a\|b\|\|c/);
  }],
  ["text without one goes in whole, without the focus", async () => {
    await userIsElsewhere();
    const typed = await type("Query", "perché no 👍");
    assert.match(typed.text, /^typed 11 characters into e\d+$/);
    const after = await state();
    assert.match(after, /query: perché no 👍/);
    assert.match(after, /sent: nothing/);
  }],
  ["characters off the keyboard layout all arrive as keys", async () => {
    // More of them than there are keycodes to borrow, some used twice.
    const text = "è àòù ñß €£ žščř ąęłź ğış — абвгдеж αβγδε 日本語 👍 è";
    await call("click", { element_id: idOf(await state(), "Query") });
    const typed = await call("type_text", { text: `${text}\n` });
    assert.ok(!typed.error, typed.text);
    await sleep(400);
    const sent = /sent: (.*)"/.exec(await state())?.[1];
    assert.equal(sent, text);
    const kept = execFileSync("xmodmap", ["-pke"], { encoding: "utf8" });
    assert.equal(kept, layout, "the keyboard is as it was");
  }],
  ["a click on a field in a window behind brings the keys there", async () => {
    await userIsElsewhere();
    const clicked = await call("click", { element_id: idOf(await state(), "Query") });
    assert.match(clicked.text, /^focused e\d+$/);
    await call("type_text", { text: "mine\n" });
    await sleep(300);
    assert.match(await state(), /sent: mine/);
    assert.match((await call("get_app_state", { app: String(other.pid) })).text, /other: "/, "nothing went to the person's window");
  }],
  ["a focused password field is left alone", async () => {
    await userIsElsewhere();
    await call("click", { element_id: idOf(await state(), "Secret") });
    await sleep(300);
    const typed = await call("type_text", { text: "hunter2\n" });
    assert.match(typed.text, /password field, so nothing was typed/);
    assert.match(await state(), /secret length 0/);
  }],
];

let failed = 0;
for (const [name, run] of checks) {
  main = spawn("python3", [fixture, "main"], { stdio: "inherit" });
  other = spawn("python3", [fixture, "other"], { stdio: "inherit" });
  try {
    let ready = false;
    for (let tries = 0; tries < 50 && !ready; tries++) {
      await sleep(200);
      // Both on screen, not only in the accessibility tree: a window mapped
      // later takes the focus from whatever has it.
      const { text } = await call("list_windows");
      ready = /"LHMain"/.test(text) && /"LHOther"/.test(text) && /"Query"/.test(await state());
    }
    await run();
    console.log(`ok   ${name}`);
  } catch (error) {
    failed += 1;
    console.error(`FAIL ${name}\n     ${error.message.replace(/\n/g, "\n     ")}\n     state: ${(await state()).replace(/\n/g, "\n     ")}\n     other: ${(await call("get_app_state", { app: String(other.pid) })).text.replace(/\n/g, "\n     ")}\n     windows: ${(await call("list_windows")).text}`);
  } finally {
    main.kill();
    other.kill();
    await sleep(400);
  }
}
server.stdin.end();
if (failed) process.exitCode = 1;
else console.log("linux input OK");
