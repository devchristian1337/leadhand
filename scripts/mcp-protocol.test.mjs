#!/usr/bin/env node
// Both MCP protocol eras over stdio against a built server, on any platform.
// Modern (2026-07-28) requests carry their revision and capabilities in
// `_meta` and need no handshake: server/discover, tools/list and tools/call
// answer in the modern envelope (resultType, serverInfo, cache hints), an
// unknown revision is refused with the supported list, and a request missing
// required `_meta` is invalid params. Legacy clients that open with initialize
// keep the handshake envelope. In both, a cancelled request stops and is never
// answered, and a malformed message is refused without ending the server. Runs
// only wait, run_steps and run_script, which need no permission or open app.
//
//   node scripts/mcp-protocol.test.mjs <path to leadhand binary>
import { spawn } from "node:child_process";
import { createInterface } from "node:readline";
import assert from "node:assert/strict";

const binary = process.argv[2];
if (!binary) {
  console.error("usage: node scripts/mcp-protocol.test.mjs <server binary>");
  process.exit(2);
}

const MODERN = "2026-07-28";
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const exited = (server) =>
  new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error("the server did not exit when stdin closed")), 10_000);
    server.on("exit", () => (clearTimeout(timer), resolve()));
  });
const meta = (version = MODERN, extra = {}) => ({
  _meta: {
    "io.modelcontextprotocol/protocolVersion": version,
    "io.modelcontextprotocol/clientCapabilities": {},
    "io.modelcontextprotocol/clientInfo": { name: "mcp-protocol-test", version: "0" },
    ...extra,
  },
});

function start() {
  const server = spawn(binary, [], { stdio: ["pipe", "pipe", "inherit"], env: { ...process.env, COMPUTER_USE_BROWSER: "0" } });
  const pending = new Map();
  const unsolicited = [];
  createInterface({ input: server.stdout }).on("line", (line) => {
    const message = JSON.parse(line);
    const resolve = pending.get(message.id);
    if (resolve) {
      pending.delete(message.id);
      resolve(message);
    } else {
      unsolicited.push(message);
    }
  });
  let nextId = 0;
  const request = (method, params) =>
    new Promise((resolve, reject) => {
      const id = `r${++nextId}`;
      const timer = setTimeout(() => reject(new Error(`${method} got no answer`)), 20_000);
      pending.set(id, (message) => {
        clearTimeout(timer);
        resolve(message);
      });
      server.stdin.write(JSON.stringify({ jsonrpc: "2.0", id, method, ...(params === undefined ? {} : { params }) }) + "\n");
    });
  const raw = (line) => server.stdin.write(Buffer.isBuffer(line) ? Buffer.concat([line, Buffer.from("\n")]) : line + "\n");
  // The next line that answers no request by id: an error with id null, or a batch.
  const stray = async () => {
    for (let waited = 0; waited < 10_000; waited += 20) {
      if (unsolicited.length) return unsolicited.shift();
      await sleep(20);
    }
    throw new Error("no answer");
  };
  const notify = (method, params) => server.stdin.write(JSON.stringify({ jsonrpc: "2.0", method, params }) + "\n");
  return { server, request, notify, raw, stray, unsolicited };
}

// ── modern: no initialize at all ────────────────────────────────────────────
{
  const { server, request, unsolicited } = start();

  const discovered = await request("server/discover", meta());
  assert.equal(discovered.error, undefined, JSON.stringify(discovered));
  const d = discovered.result;
  assert.equal(d.resultType, "complete");
  assert.equal(d.supportedVersions[0], MODERN);
  assert.ok(d.supportedVersions.includes("2025-11-25"), "legacy revisions stay listed for dual-era clients");
  assert.deepEqual(d.capabilities.tools, { listChanged: false });
  assert.equal(d._meta["io.modelcontextprotocol/serverInfo"].name, "mt-desktop");
  assert.match(d._meta["io.modelcontextprotocol/serverInfo"].version, /^\d+\.\d+\.\d+/);
  assert.ok(d.instructions.includes("get_app_state"));
  assert.ok(Number.isInteger(d.ttlMs) && d.ttlMs > 0);
  assert.ok(["public", "private"].includes(d.cacheScope));

  const listed = (await request("tools/list", meta())).result;
  assert.equal(listed.resultType, "complete");
  assert.ok(listed.tools.some((tool) => tool.name === "get_app_state"));
  assert.ok(!listed.tools.some((tool) => tool.name.startsWith("browser_")), "browser tools follow the setting");
  assert.ok(Number.isInteger(listed.ttlMs) && listed.ttlMs > 0);
  assert.equal(listed._meta["io.modelcontextprotocol/serverInfo"].name, "mt-desktop");
  const again = (await request("tools/list", meta())).result;
  assert.deepEqual(again.tools.map((tool) => tool.name), listed.tools.map((tool) => tool.name), "deterministic order");

  const waited = (await request("tools/call", { name: "wait", arguments: { seconds: 0.01 }, ...meta(MODERN, { traceparent: "00-0af7651916cd43dd8448eb211c80319c-00f067aa0ba902b7-01" }) })).result;
  assert.equal(waited.resultType, "complete");
  assert.equal(waited.isError, false, JSON.stringify(waited));
  assert.equal(waited.content[0].type, "text");

  const failed = (await request("tools/call", { name: "wait", arguments: { seconds: -1 }, ...meta() })).result;
  assert.equal(failed.resultType, "complete", "a tool error is still a complete result");
  assert.equal(failed.isError, true);

  const unsupported = await request("tools/list", meta("1900-01-01"));
  assert.equal(unsupported.error?.code, -32022, JSON.stringify(unsupported));
  assert.equal(unsupported.error.data.requested, "1900-01-01");
  assert.ok(unsupported.error.data.supported.includes(MODERN));

  const noCaps = await request("tools/list", { _meta: { "io.modelcontextprotocol/protocolVersion": MODERN } });
  assert.equal(noCaps.error?.code, -32602, JSON.stringify(noCaps));

  // A dual-era client's stdio probe without `_meta` must fail, not succeed as legacy.
  const bare = await request("server/discover", {});
  assert.ok(bare.error, JSON.stringify(bare));

  const unknown = await request("resources/list", meta());
  assert.equal(unknown.error?.code, -32601, JSON.stringify(unknown));

  assert.equal((await request("ping", meta())).error?.code, -32601, "2026-07-28 has no ping");

  // A call that reaches no tool is a protocol error, not a tool's.
  for (const params of [{ name: "no_such_tool", arguments: {} }, { arguments: {} }, { name: "wait", arguments: "1" }]) {
    const refused = await request("tools/call", { ...params, ...meta() });
    assert.equal(refused.error?.code, -32602, JSON.stringify(refused));
  }
  const off = (await request("tools/call", { name: "browser_list_tabs", arguments: {}, ...meta() })).result;
  assert.equal(off?.isError, true, "a tool that is switched off says so itself");

  assert.deepEqual(unsolicited, [], "nothing is written that was not asked for");
  server.stdin.end();
}

// ── legacy: initialize, then bare requests, unchanged ───────────────────────
{
  const { server, request, notify, unsolicited } = start();
  const init = (await request("initialize", { protocolVersion: "2025-11-25", capabilities: {}, clientInfo: { name: "legacy", version: "0" } })).result;
  assert.equal(init.protocolVersion, "2025-11-25");
  assert.equal(init.serverInfo.name, "mt-desktop");
  assert.deepEqual(init.capabilities, { tools: { listChanged: false } });
  // A legacy client asking for a revision the handshake does not have gets the newest it does.
  const asked = (await request("initialize", { protocolVersion: MODERN, capabilities: {} })).result;
  assert.equal(asked.protocolVersion, "2025-11-25");
  notify("notifications/initialized", {});

  const listed = (await request("tools/list", {})).result;
  assert.equal(listed.resultType, undefined, "legacy answers carry no modern fields");
  assert.equal(listed.ttlMs, undefined);
  const waited = (await request("tools/call", { name: "wait", arguments: { seconds: 0.01 } })).result;
  assert.equal(waited.isError, false);
  assert.equal(waited.resultType, undefined);
  assert.deepEqual((await request("ping")).result, {});

  // The same process serves a modern request too: eras are chosen per request.
  const modern = (await request("tools/list", meta())).result;
  assert.equal(modern.resultType, "complete");
  assert.deepEqual(modern.tools, listed.tools);

  assert.deepEqual(unsolicited, [], "notifications are never answered");
  server.stdin.end();
}

// ── cancellation: the work stops, and the request is never answered ─────────
{
  const { server, raw, request, notify, unsolicited } = start();
  await request("server/discover", meta());
  const call = (id, name, args) => raw(JSON.stringify({ jsonrpc: "2.0", id, method: "tools/call", params: { name, arguments: args, ...meta() } }));
  const long = { seconds: 15 };
  for (const [name, args] of [
    ["wait", long],
    ["run_steps", { steps: [{ tool: "wait", args: long }, { tool: "wait", args: long }] }],
    ["run_script", { script: "call('wait', { seconds: 15 }); call('wait', { seconds: 15 });", timeout_ms: 60000 }],
    // A script cannot go on by catching what a cancelled call throws.
    ["run_script", { script: "while (true) { try { call('wait', { seconds: 15 }); } catch {} }", timeout_ms: 60000, max_calls: 1000 }],
    ["run_script", { script: "while (true) {}", timeout_ms: 60000 }],
  ]) {
    call(`cancel-${name}`, name, args);
    await sleep(300);
    const began = Date.now();
    notify("notifications/cancelled", { requestId: `cancel-${name}`, reason: "test", ...meta() });
    await request("server/discover", meta());
    assert.ok(Date.now() - began < 3000, `${name} went on for ${Date.now() - began} ms after it was cancelled`);
  }
  // Cancelled while it waited its turn: the running call goes on, that one never starts.
  call(501, "wait", { seconds: 0.6 });
  call(502, "wait", long);
  notify("notifications/cancelled", { requestId: 502 });
  // Neither an unknown id nor a finished one does anything.
  notify("notifications/cancelled", { requestId: "never-sent" });
  notify("notifications/cancelled", {});
  const after = (await request("tools/call", { name: "wait", arguments: { seconds: 0.01 }, ...meta() })).result;
  assert.equal(after.isError, false, "the next call is not cancelled with it");
  assert.deepEqual(unsolicited.map((message) => message.id), [501], JSON.stringify(unsolicited));

  // What was asked before stdin closes is still answered.
  const last = request("tools/call", { name: "wait", arguments: { seconds: 0.3 }, ...meta() });
  const gone = exited(server);
  server.stdin.end();
  assert.equal((await last).result.isError, false);
  await gone;
}

// ── malformed messages, and batches in the one revision that has them ───────
{
  const { server, raw, stray, request, notify, unsolicited } = start();
  const refused = async (line, code, id = null) => {
    raw(line);
    const answer = await stray();
    assert.equal(answer.error?.code, code, `${line} → ${JSON.stringify(answer)}`);
    assert.equal(answer.id, id, `${line} → ${JSON.stringify(answer)}`);
  };
  const ping = (id) => ({ jsonrpc: "2.0", id, method: "ping" });
  await refused("{ not json", -32700);
  await refused(Buffer.concat([Buffer.from('{"jsonrpc":"2.0","id":1,"method":"ping'), Buffer.from([0xff, 0xfe]), Buffer.from('"}')]), -32700);
  await refused("42", -32600);
  await refused(JSON.stringify(ping(null)), -32600);
  await refused(JSON.stringify(ping(true)), -32600);
  await refused(JSON.stringify({ id: 7, method: "ping" }), -32600, 7);
  await refused(JSON.stringify({ jsonrpc: "2.0", id: 8 }), -32600, 8);
  await refused(JSON.stringify({ ...ping(9), params: [1] }), -32602, 9);
  await refused(JSON.stringify([ping(10)]), -32600);
  assert.deepEqual((await request("ping")).result, {}, "still serving, and the refused batch left nothing behind");

  const init = (await request("initialize", { protocolVersion: "2025-03-26", capabilities: {} })).result;
  assert.equal(init.protocolVersion, "2025-03-26");
  raw(JSON.stringify([
    ping(11),
    { jsonrpc: "2.0", method: "notifications/initialized" },
    { jsonrpc: "2.0", id: 12, method: "tools/call", params: { name: "wait", arguments: { seconds: 0.01 } } },
    { jsonrpc: "2.0", id: 13, method: "initialize", params: { protocolVersion: "2025-03-26" } },
    1,
  ]));
  const batch = await stray();
  assert.ok(Array.isArray(batch), JSON.stringify(batch));
  assert.deepEqual(batch.map((answer) => [answer.id, answer.error?.code]), [[11, undefined], [12, undefined], [13, -32600], [null, -32600]]);
  await refused("[]", -32600);
  raw(JSON.stringify([{ jsonrpc: "2.0", method: "notifications/initialized" }]));
  notify("notifications/initialized");
  assert.deepEqual((await request("ping")).result, {});

  assert.deepEqual(unsolicited, [], "a batch of notifications is not answered");
  server.stdin.end();
}

console.log("mcp protocol OK: 2026-07-28 and legacy envelopes, errors, cancellation, malformed messages, batches");
