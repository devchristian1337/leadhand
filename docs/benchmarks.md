# Reading a Windows accessibility tree

[Overview](../README.md#benchmarks) · [Raw timings](bench-read.json) · [MCP client](../scripts/bench-read.mjs) · [Test window](../scripts/bench-seats.ps1)

On 25 December 2026 we measured how long an MCP client waited for a text description of one native window. Leadhand returned all 96 seat labels in a median of **134.2 ms**. All three servers returned every expected label on every call.

| Server | 12 buttons, median | 12 buttons, p95 | 96 buttons, median | 96 buttons, p95 |
| --- | ---: | ---: | ---: | ---: |
| Leadhand 0.21.0 | 19.1 ms | 19.8 ms | 134.2 ms | 155.9 ms |
| [Zavora computer-use-mcp](https://github.com/zavora-ai/computer-use-mcp) 8.0.1 | 26.3 ms | 28.9 ms | 174.8 ms | 220.8 ms |
| [Cua Driver](https://github.com/trycua/cua) 0.78.0 | 32.5 ms | 39.5 ms | 246.2 ms | 367.8 ms |

## What the numbers cover

- **Machine.** Windows 11 Pro build 26200, Intel Core i7-13700KF, Node.js 24.19.0. Leadhand was built in release mode from [536f761](https://github.com/devchristian1337/leadhand/commit/536f76130dccc38874be0527a1fdded480c96f8f). The JSON records the source revision, UTC start time and versions reported by the servers.
- **Window.** The same WinForms process and window for all three servers at each size. The first grid has 3 rows of 4 buttons (A01–C04), the second has 8 rows of 12 (A01–H12). All seats are visible. The README illustration shows the first grid with a guidance overlay for explanation.
- **Tools.** Leadhand `get_app_state` targets the process ID with the Chrome bridge off. Cua Driver `get_window_state` takes the process and window IDs with `include_screenshot: false`. Zavora `get_ui_tree` takes the window ID with its `ax` tool profile enabled. Each server uses its own text format and may include different metadata.
- **Timing.** Three persistent stdio servers, one request at a time. The client times each `tools/call` from before JSON serialization through response parsing with `performance.now()`. It checks the seat labels after stopping the clock. Any error, non-text content or mismatched label set aborts the run.
- **Sampling.** Three warm-ups and 24 measured calls per server per size. Each of the six possible server orders occurs four times in the measured rounds. No outliers were removed. The median averages the 12th and 13th sorted samples. The nearest-rank p95 is the 23rd and is sensitive to individual slow calls.

This is a controlled test on one machine with a static grid. It excludes process startup, window discovery, screenshots, input, model time and task success. Results may change in a browser, a virtualized list or a different OS.

## Reproduce the test

Use an unlocked Windows x64 desktop with Rust, Node.js 24, Git and Cua Driver 0.78.0 on `PATH`. From the repository root in PowerShell, run the following. Two temporary windows will appear in turn. Leave them open and unminimized until the script exits.

```powershell
cargo build --manifest-path windows-linux/Cargo.toml --release --locked
cua-driver --version
$tools = Join-Path $env:TEMP "leadhand-bench"
npm install --prefix $tools --ignore-scripts --no-audit --no-fund @zavora-ai/computer-use-mcp@8.0.1
$zavora = Join-Path $tools "node_modules/@zavora-ai/computer-use-mcp"
node scripts/bench-read.mjs $zavora "$tools/results.json"
```

The result contains milliseconds per round in `cases[].samples`. To publish a new run, replace [bench-read.json](bench-read.json) with the complete result, run `node scripts/readme-charts.mjs` and update the table, environment notes and README alt text. The SVG generator needs only Node.js.
