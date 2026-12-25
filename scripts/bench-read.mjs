#!/usr/bin/env node
// Run from the repository root on an interactive Windows desktop. See docs/benchmarks.md.
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { writeFileSync } from "node:fs";
import { cpus, release } from "node:os";
import { join } from "node:path";
import { createInterface } from "node:readline";
import { setTimeout as sleep } from "node:timers/promises";
import { fileURLToPath } from "node:url";

const [zavora, output] = process.argv.slice(2);
assert(process.platform === "win32" && zavora && output,
  "Usage: node scripts/bench-read.mjs <path to @zavora-ai/computer-use-mcp> <output.json>");
const fixture = fileURLToPath(new URL("bench-seats.ps1", import.meta.url));
const warmups = 3;
const rounds = 24;
const children = new Set();

function start(command, args, extraEnv = {}) {
  const child = spawn(command, args, {
    windowsHide: command !== "powershell.exe",
    stdio: ["pipe", "pipe", "inherit"],
    env: { ...process.env, ...extraEnv },
  });
  children.add(child);
  const lines = createInterface({ input: child.stdout })[Symbol.asyncIterator]();
  child.on("error", err => child.stdout.destroy(err));
  return {
    pid: child.pid,
    send: message => child.stdin.write(JSON.stringify({ jsonrpc: "2.0", ...message }) + "\n"),
    async receive() {
      const timeout = setTimeout(() => child.kill(), 30000);
      try {
        const { done, value } = await lines.next();
        assert(!done, command + " stopped or timed out");
        return value;
      } finally {
        clearTimeout(timeout);
      }
    },
    close() {
      child.kill();
      children.delete(child);
    },
  };
}

async function connect(command, args, extraEnv) {
  const server = start(command, args, extraEnv);
  let id = 0;
  async function rpc(method, params) {
    server.send({ id: ++id, method, params });
    for (;;) {
      const reply = JSON.parse(await server.receive());
      if (reply.id !== id) continue; // Notifications
      if (reply.error) throw new Error(JSON.stringify(reply.error));
      return reply.result;
    }
  }
  const { serverInfo } = await rpc("initialize", {
    protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "bench-read", version: "1" },
  });
  server.send({ method: "notifications/initialized" });
  return {
    version: serverInfo.version,
    read: (name, args) => rpc("tools/call", { name, arguments: args }),
  };
}

async function measure(rows, columns, servers) {
  const window = start("powershell.exe", ["-NoProfile", "-WindowStyle", "Hidden", "-STA", "-File", fixture,
    "-Rows", String(rows), "-Columns", String(columns)]);
  const pid = window.pid;
  const window_id = Number(await window.receive());
  assert(Number.isSafeInteger(window_id) && window_id > 0);
  await sleep(500);
  const calls = {
    leadhand: () => servers.leadhand.read("get_app_state", { app: String(pid) }),
    cua: () => servers.cua.read("get_window_state", { pid, window_id, include_screenshot: false }),
    zavora: () => servers.zavora.read("get_ui_tree", { window_id }),
  };
  const keys = Object.keys(calls);
  const expected = Array.from({ length: rows * columns }, (_, i) =>
    String.fromCharCode(65 + Math.floor(i / columns)) + String(i % columns + 1).padStart(2, "0"));
  // Each server occupies each position equally often, including after warm-up.
  const orders = [[0, 1, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0], [1, 0, 2], [0, 2, 1]];
  console.log(`Reading ${expected.length} buttons with ${keys.join(", ")}`);
  const samples = [];
  for (let pass = 0; pass < warmups + rounds; pass++) {
    const sample = {};
    for (const index of orders[pass % orders.length]) {
      const key = keys[index];
      const startTime = performance.now();
      const reply = await calls[key]();
      const ms = performance.now() - startTime;
      const text = reply.content.map(item => item.text).join("\n");
      assert(!reply.isError, key + ": " + text.slice(0, 200));
      assert(reply.content.every(item => item.type === "text"), key + " returned non-text content");
      const labels = new Set(text.match(/\b[A-Z]\d\d\b/g));
      assert.deepEqual(labels, new Set(expected), key + " returned the wrong seat map");
      sample[key] = Number(ms.toFixed(3));
    }
    if (pass >= warmups) samples.push(sample);
  }
  window.close();
  return { rows, columns, samples };
}

try {
  const servers = {
    leadhand: await connect("windows-linux/target/release/leadhand.exe", [], { COMPUTER_USE_BROWSER: "0" }),
    cua: await connect("cua-driver", ["mcp"]),
    zavora: await connect(process.execPath, [join(zavora, "dist/launch.js")], { COMPUTER_USE_PROFILE: "ax" }),
  };
  const result = {
    timestamp: new Date().toISOString(),
    revision: execFileSync("git", ["rev-parse", "HEAD"], { encoding: "utf8" }).trim(),
    windows: release(), cpu: cpus()[0].model, node: process.version,
    versions: {
      leadhand: servers.leadhand.version,
      cua: servers.cua.version,
      zavora: servers.zavora.version,
    },
    warmups, rounds,
    cases: [await measure(3, 4, servers), await measure(8, 12, servers)],
  };
  writeFileSync(output, JSON.stringify(result, null, 2) + "\n");
} finally {
  for (const child of children) child.kill();
}
