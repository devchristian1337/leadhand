#!/usr/bin/env node
// Times MCP tool calls against a munim-computer-use binary with no model in
// the loop, so the numbers are the server's own.
//
//   node bench-mcp.js <binary> <scenario.json> [--runs N] [--show]
//   node bench-mcp.js <binary> --list
//
// A scenario is { "steps": [ { "name", "tool", "args" } ] }.
const { spawn } = require("node:child_process");
const fs = require("node:fs");
const readline = require("node:readline");

const [binary, scenarioPath, ...rest] = process.argv.slice(2);
const flag = (name) => rest.includes(name) || scenarioPath === name;
const runs = Number(rest[rest.indexOf("--runs") + 1]) || 1;

const child = spawn(binary, [], {
  stdio: ["pipe", "pipe", "inherit"],
  env: { ...process.env, COMPUTER_USE_SPEED: process.env.COMPUTER_USE_SPEED || "fastest" },
});
const pending = new Map();
readline.createInterface({ input: child.stdout }).on("line", (line) => {
  let message;
  try {
    message = JSON.parse(line);
  } catch {
    return;
  }
  const done = pending.get(message.id);
  if (done) {
    pending.delete(message.id);
    done(message);
  }
});
let nextId = 1;
const rpc = (method, params) =>
  new Promise((resolve) => {
    const id = nextId++;
    pending.set(id, resolve);
    child.stdin.write(JSON.stringify({ jsonrpc: "2.0", id, method, params }) + "\n");
  });
const textOf = (reply) =>
  reply.error
    ? `RPC ERROR ${reply.error.message}`
    : (reply.result.content || [])
        .map((item) => item.text || `[${item.type}]`)
        .join("\n");
const median = (values) => [...values].sort((a, b) => a - b)[Math.floor(values.length / 2)];

(async () => {
  await rpc("initialize", {
    protocolVersion: "2024-11-05",
    capabilities: {},
    clientInfo: { name: "bench", version: "0" },
  });
  child.stdin.write(JSON.stringify({ jsonrpc: "2.0", method: "notifications/initialized" }) + "\n");
  if (flag("--list")) {
    const tools = (await rpc("tools/list", {})).result.tools;
    for (const tool of tools) {
      console.log(tool.name, JSON.stringify(Object.keys(tool.inputSchema.properties || {})));
    }
    child.stdin.end();
    return;
  }
  const scenario = JSON.parse(fs.readFileSync(scenarioPath, "utf8"));
  const times = scenario.steps.map(() => []);
  for (let run = -1; run < runs; run++) {
    // Run -1 is the untimed setup: open the apps the scenario drives.
    const steps = run < 0 ? scenario.setup || [] : scenario.steps;
    for (const [index, step] of steps.entries()) {
      const args = JSON.parse(JSON.stringify(step.args || {}).replaceAll("{run}", String(run + 1)));
      const start = process.hrtime.bigint();
      const reply = await rpc("tools/call", { name: step.tool, arguments: args });
      const ms = Number(process.hrtime.bigint() - start) / 1e6;
      if (run >= 0) times[index].push(ms);
      const text = textOf(reply);
      const failed = reply.error || reply.result.isError;
      if (flag("--show") || failed) {
        console.log(`--- ${step.name} (${ms.toFixed(0)} ms)${failed ? " ERROR" : ""}\n${text.slice(0, step.show || 600)}`);
      }
      // Input goes to the app last read: after a failed step, or a step that
      // landed in another window, the next keys would reach the wrong app.
      const stray = step.expect && !text.includes(step.expect.replaceAll("{run}", String(run + 1)));
      if (failed || stray) {
        console.log(`ABORTED at "${step.name}"${stray ? `: result lacks "${step.expect}"` : ""}`);
        child.stdin.end();
        process.exit(1);
      }
    }
  }
  let total = 0;
  console.log(`\n${"step".padEnd(34)} median ms   all`);
  for (const [index, step] of scenario.steps.entries()) {
    const mid = median(times[index]);
    if (!step.untimed) total += mid;
    console.log(
      `${(step.untimed ? "(" + step.name + ")" : step.name).padEnd(34)} ${mid.toFixed(0).padStart(8)}   ${times[index].map((t) => t.toFixed(0)).join(" ")}`,
    );
  }
  console.log(`${"TOTAL (timed steps)".padEnd(34)} ${total.toFixed(0).padStart(8)}`);
  child.stdin.end();
})();
