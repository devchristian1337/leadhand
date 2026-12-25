<p align="center">
  <img alt="Leadhand: step-by-step on-screen guidance" src="./.github/resources/banner.jpg" width="100%">
</p>

<h1 align="center">Leadhand</h1>

<p align="center">
  <a aria-label="License" href="./LICENSE">
    <img alt="License: Apache-2.0" src="https://img.shields.io/badge/License-Apache%202.0-success.svg?style=flat-square&color=33CC12" />
  </a>
  <a aria-label="MCP" href="https://modelcontextprotocol.io" target="_blank">
    <img alt="MCP stdio server" src="https://img.shields.io/badge/MCP-stdio%20server-8A2BE2?style=flat-square" />
  </a>
  <img alt="Platforms" src="https://img.shields.io/badge/Platforms-macOS%20%7C%20Windows%20%7C%20Linux-lightgrey?style=flat-square" />
</p>

<p align="center">
  <a aria-label="quick start" href="#quick-start"><b>Quick start</b></a>
&ensp;•&ensp;
  <a aria-label="npm package" href="https://www.npmjs.com/package/leadhand">npm</a>
&ensp;•&ensp;
  <a aria-label="releases" href="https://github.com/devchristian1337/leadhand/releases">Releases</a>
&ensp;•&ensp;
  <a aria-label="report issues" href="https://github.com/devchristian1337/leadhand/issues">Report Issues</a>
&ensp;•&ensp;
  <a aria-label="original project" href="https://github.com/munimtechnologies/munim-computer-use">Forked from munim-computer-use</a>
</p>

## Introduction

**Leadhand** is an open-source [MCP](https://modelcontextprotocol.io) server — a computer-use agent (CUA) backend — that lets any coding agent use your computer the way a person does. It reads the screen through accessibility trees, clicks and types **in the background** so your mouse stays yours, shows an agent pointer where it is working, zooms in on small text, and drives tabs in your signed-in Chrome — on **macOS, Windows and Linux**.

It is built to be fast. On Windows 11, Leadhand 0.20.1 reads a File Explorer window in **44 ms** (~2.1K tokens) from 100 to 20,000 files, clicks Calculator buttons by element id in **4–5 ms** per click (`20.5 ms` for five clicks), starts an already-running app check in **3 ms**, and captures a live display frame in **15 ms** (vs 26 ms one-shot) ([Speed](#speed), [Benchmarks](#benchmarks)). It can watch the screen live, point out where to click with a caption, annotate a whole screen like a labelled diagram (on Windows), teach a task by demonstrating it or by guiding your own clicks, and stop the moment you press Escape twice. It also chooses menu items by path, runs an element's own accessibility actions, waits for an element instead of sleeping, manages windows, quits apps, clicks with any button and modifier, and in Chrome scrolls, drags, goes back and forward, and reads the console and network.

**Works with Claude Code, Codex and Cursor**, or any other MCP client, with any model — no vision model is required for interaction.

**Leadhand is a fork of [munim-computer-use](https://github.com/munimtechnologies/munim-computer-use)**, which Munim Technologies built as the Computer Use engine of MT Code. The fork adds teaching a task on screen (by demonstrating it or by guiding the person's own clicks), a pixel-art hand for the Windows agent pointer, and faster app starts. It has its own npm package, `leadhand`, with a prebuilt binary for Windows; on macOS and Linux it is [built from source](#macos-and-linux-build-it). `npx munim-computer-use` installs the original without these changes.

## Table of contents

- [Quick start](#quick-start)
- [Capability coverage](#capability-coverage)
- [Benchmarks](#benchmarks)
- [Why it works well](#why-it-works-well)
- [Works alongside you](#works-alongside-you)
- [Apps and sites the agent may use](#apps-and-sites-the-agent-may-use)
- [Speed](#speed)
- [Showing the user, and handing back control](#showing-the-user-and-handing-back-control)
- [Voice assistant](#voice-assistant)
- [Tools](#tools-61)
- [Repository layout](#repository-layout)
- [Environment flags](#environment-flags)
- [Embedding in an app](#embedding-in-an-app)
- [Prompting your agent](#prompting-your-agent)
- [Contributing](#contributing)
- [Credits and license](#credits-and-license)

## Quick start

### Windows

You need [Node.js](https://nodejs.org) 18 or later and an x64 PC. Register Leadhand with your agent:

```sh
# Claude Code. Add `--scope user` to register it for every project instead of just this one.
claude mcp add leadhand -- npx -y leadhand
```

```sh
# Codex — writes the entry below into ~/.codex/config.toml for you
codex mcp add leadhand -- npx -y leadhand
```

```toml
# Codex — ~/.codex/config.toml, if you would rather edit it yourself
[mcp_servers.leadhand]
command = "npx"
args = ["-y", "leadhand"]
```

```json
// Cursor — in ~/.cursor/mcp.json (every project) or .cursor/mcp.json (one repository)
{ "mcpServers": { "leadhand": { "command": "npx", "args": ["-y", "leadhand"] } } }
```

The first start downloads the binary for that version from the [GitHub release](https://github.com/devchristian1337/leadhand/releases) into `%LOCALAPPDATA%\leadhand\npm`; later ones use that copy. Without Node, download `leadhand-windows-x64.zip` from the release, put `leadhand.exe` somewhere that stays put and register it by its path. The binary is not signed, so Windows may warn about one downloaded with a browser.

For the `browser_*` tools, also set up the [Chrome extension](#chrome-extension-optional).

### macOS and Linux: build it

There is no prebuilt binary for these yet ([Build from source](#build-from-source) lists what Fedora needs first). The same steps work on Windows.

1. Build the server for your system:

```sh
# Linux / Windows — the binary is windows-linux/target/release/leadhand (leadhand.exe on Windows)
cd windows-linux && cargo build --release
# macOS — the binary is macos/.build/release/leadhand
cd macos && swift build -c release
```

2. Copy the binary somewhere that stays put (`/usr/local/bin/leadhand`, or `%LOCALAPPDATA%\Programs\leadhand\leadhand.exe`). A server that is running keeps its file open, so registering the build folder itself makes the next build fail on Windows.
3. macOS only: run `leadhand request-permissions` once to be prompted for Accessibility and Screen Recording.
4. Register it with your agent as above, with the binary's path in place of `npx -y leadhand`:

```sh
claude mcp add leadhand -- /usr/local/bin/leadhand
```

### Try it

Then ask: _"Open Safari, find the cheapest flight to Denver on Tuesday and put it in a note."_ The agent reads the UI with `get_app_state`, acts by element id, and verifies with `screenshot`.

On Windows you can also skip the agent and talk to Leadhand directly: `npx -y leadhand voice` needs only a Gemini API key ([Voice assistant](#voice-assistant)).

## Capability coverage

**Leadhand** compared against nine other computer-use servers and agent features across 33 capabilities, from each project's own README or docs (September–December 2026; sources under [Credits and license](#credits-and-license)).

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="./.github/resources/chart-coverage-dark.svg">
  <img alt="Capability coverage: Leadhand 31 plus 1 partly of 33 rows; Cua Driver 16 plus 10 partly of 32; computer-use-mcp (zavora) 14 plus 1 partly of 32; Windows-MCP 6 plus 5 partly of 31; open-computer-use 7 plus 3 partly of 32; Codex Computer Use 4 plus 5 partly of 28; Anthropic reference demo 6 plus 1 partly of 24; OpenAI Skydive 6 of 24; MacOS-MCP 4 plus 2 partly of 31; OpenAI Agents API 3 plus 1 partly of 18" src="./.github/resources/chart-coverage-light.svg" width="820">
</picture>

Items marked `n/a` for a project are omitted from its track; we picked the capabilities, so read this as a feature map rather than a neutral benchmark. Also looked at: [mediar-ai/mcp-server-macos-use](https://github.com/mediar-ai/mcp-server-macos-use), [deploymenttheory/windows-mcp-server](https://github.com/deploymenttheory/windows-mcp-server), [nuphus-mcp](https://github.com/mrpulor-gh/nuphus-mcp), [computer-control-mcp](https://github.com/AB498/computer-control-mcp), and [microsoft/playwright-mcp](https://github.com/microsoft/playwright-mcp). Corrections welcome — open an issue with a link.

## Benchmarks

Measured on **21 December 2026** with **Leadhand 0.20.1** on Windows 11 Pro (Build 26200, Intel Core i7-13700KF, 32 GB RAM) against each competitor's latest release: Cua Driver 0.78.0, computer-use-mcp 8.0.1 (zavora), Windows-MCP 0.9.1 and open-computer-use 1.1.7. macOS and Linux benchmarks will be added once Leadhand is built and measured on those platforms.

### Windows 11 · File Explorer

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="./.github/resources/chart-scale-dark.svg">
  <img alt="Five servers reading File Explorer with 100 to 20,000 files on Windows 11. Time per read: Leadhand 0.20.1 44 to 45 ms, Cua Driver 0.78.0 64 to 75 ms, zavora 8.0.1 188 to 220 ms, Windows-MCP 0.9.1 252 to 308 ms, open-computer-use 1.1.7 806 to 825 ms. Tokens per read: Leadhand about 2.1K, Windows-MCP about 4.0K, Cua Driver about 4.4K, open-computer-use about 7.0K, zavora about 9.4K." src="./.github/resources/chart-scale-light.svg" width="820">
</picture>

**Leadhand 0.20.1** stays flat at **44–45 ms** and **~2.1K tokens** from 100 to 20,000 files — the fastest and smallest read of all five servers (1.5× faster than Cua Driver 0.78.0, 4.3× faster than zavora, 6× faster than Windows-MCP and 18× faster than open-computer-use, with roughly half the tokens of Cua Driver and Windows-MCP). Every server stayed running over stdio using its text-only read tool (`get_app_state`, `get_window_state`, `Snapshot`, `get_ui_tree`), taking turns in a newly shuffled order across 12 warm passes after warm-up; every server listed the visible files (15–16 items), and File Explorer stayed in front for Windows-MCP's `Snapshot`.

### Acting

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="./.github/resources/chart-acting-dark.svg">
  <img alt="Five clicks of 1 + 2 = on Windows 11 Calculator by element id. Leadhand 0.20.1 fastest 20.5 ms (4.1 ms/click), Leadhand run_steps 20.6 ms (4.1 ms/click), Leadhand fast default 25.0 ms (5.0 ms/click), Cua Driver 0.78.0 38.3 ms (7.7 ms/click)." src="./.github/resources/chart-acting-light.svg" width="820">
</picture>

Five clicks of `1 + 2 =` on Calculator (`Clear entry`, `One`, `Plus`, `Two`, `Equals`) by element id after one read, median of 5 runs after warm-up with the display verified as `3` after every sequence. **Leadhand 0.20.1** completes all five clicks in **20.5 ms** (**4.1 ms/click**) at `fastest`, **20.6 ms** in one `run_steps` call, and **25.0 ms** (**5.0 ms/click**) at default `fast` — nearly 2× faster than **Cua Driver 0.78.0** (**38.3 ms**, 7.7 ms/click). At `smooth`, where Leadhand waits for the agent pointer to land before each control reacts, the five clicks take 1,385 ms (277 ms/click).

`node scripts/readme-charts.mjs` redraws all charts.

## Why it works well

- **Accessibility first, pixels second.** `get_app_state` returns the app's accessibility tree with stable element ids, so the agent presses _the button_ instead of guessing at a coordinate. It costs a fraction of the tokens of a screenshot and it is what scores highest on OSWorld-style tasks. Screenshots are for verifying and for content the tree cannot describe.
- **What is on screen, fast.** `get_app_state` lists what is in view: a list or table gives its visible rows, and anything scrolled away is skipped and counted (`offscreen: true` lists it too). Attributes are read in one request per element, and on Windows the whole window comes back in a single request. Rows of a list print one to a line. On Windows 11, File Explorer reads in **44 ms** (~2.1K tokens) from 100 to 20,000 files, faster and smaller than every other server measured (see [Benchmarks](#benchmarks)).
- **Dialogs first.** While a sheet, alert or popover blocks a window, only its controls are listed, with a note saying so, so the agent answers the dialog instead of clicking behind it.
- **Electron and Chromium apps (macOS).** Slack, VS Code, Discord and other Chromium-based apps expose their tree only to a client that asks; `get_app_state` asks, and says so while a background app is still building it.
- **Text the tree cannot describe.** When an app exposes no labelled controls, its window is read with on-device OCR (Apple Vision on macOS, Windows OCR on Windows) and the text is listed with ids that `click`, `hover`, `right_click` and `drag` accept. The image never leaves the machine. `ocr: "always"` or `"never"` overrides it.
- **Ids that fail instead of misfiring.** Every id is rechecked before an action. If its element is gone, or its role or name changed (a dialog swapped its buttons, a list re-sorted), the action fails with a clear error instead of acting on whatever sits there now.
- **Waits as long as the app takes.** `return_state` waits for the app's accessibility notifications to stop instead of a fixed pause: about 230 ms for a field edit (was 350 ms), and long enough for a sheet to finish sliding in.
- **Background control.** Events are addressed to the target window (SkyLight on macOS, UI Automation patterns and posted window messages on Windows). On macOS the agent never takes your mouse or keyboard; see [Works alongside you](#works-alongside-you) for the exact guarantee on each platform.
- **Pointer overlay, not your pointer.** An agent pointer of its own shows where the agent is acting: a pixel-art hand on Windows and in Chrome tabs, whose finger dips and sends out waves when it clicks, a soft lavender arrow on macOS and Linux. Your cursor is untouched.
- **Coordinates that land.** Every screenshot and zoom carries its screen origin and pixels-per-point. `zoom` captures any region at full physical resolution.
- **Your browser, your logins.** The Chrome extension gives the agent its own labelled tab group in your signed-in Chrome, and leaves your tabs alone unless you point it at one.
- **Or the tab you already have open.** `browser_list_tabs all=true` shows every tab in the browser and `browser_use_tab` takes one over in place — useful when the page is already signed in or mid-flow and re-opening the URL would throw that away. An adopted tab is not moved into the agent's group, not activated and not reloaded; cleanup releases it rather than closing it, and `browser_release_tab` hands it back early.
- **Hand a tab to the user.** Cleanup, including the one a server runs when it exits, closes the tabs the agent opened. To keep one, such as a form the agent filled in or a page the user asked to see, `browser_release_tab` hands it off: it leaves the agent's group, stays open where it is, and becomes the user's tab. When an agent tab does go away, `browser_list_tabs` lists it for the next hour with who closed it and why (`browser_close_tab`, `browser_close_all_tabs`, a server's exit cleanup, or the user or the page), and so does the error from any call that names it.
- **Tabs the agent's clicks open are the agent's too.** A `target=_blank` link or popup opened by an agent click or key press within 10 seconds joins that task's tabs and group, and its cleanup closes it. A tab opened from an agent tab without a recent agent action stays yours.
- **Parallel tasks, one extension.** Every MCP process gets its own tab group, and one process can run several tasks by passing a stable `session_id` on its browser calls. A task cannot drive or adopt another task's tabs, and cleanup (including a process exiting) closes only its own. Any number of MCP processes share the one extension: the first owns it and the rest go through it, and if the owner exits another takes over without closing anyone's tabs. Browser calls made during that handover wait the few seconds it takes instead of failing, and a read cut off by the owner's exit is sent again to the new owner. Tasks share Chrome's cookies and logins, and desktop apps and the clipboard are not isolated.
- **Model-agnostic.** No vision model is required for interaction; local models work too.
- **Look → act → verify.** `hover` for mouse-over menus, `wait` for loads, `query` to find a control by label without reading a whole tree.
- **Act and look in one call.** Pass `return_state: true` to any action (`click`, `type_text`, `set_value`, `browser_click`, `browser_navigate`, …) and the result carries the app's fresh accessibility tree, or the page's current snapshot. Browser actions report readiness separately: a loaded tab is not proof that delayed SPA UI has rendered. Use `wait_for_selector` for an expected visible element (see below). `state_query` narrows the desktop tree the same way `query` does.
- **Several steps, one call.** `run_steps` takes a list like click the field, type, press return and runs it in order, each step with the same checks as a direct call. The whole list is checked before anything runs, the first failing step stops the rest, and the result says what ran and what did not. Put `return_state` on it to see the app after the last step. On `type_text` and `press_key`, `app` names the app the keys go to, so a flow of shortcuts needs no read or `activate_app` before its first key.
- **Pages as text.** `browser_read` returns a page's readable text with its headings, including what is scrolled out of view, from a tab in the background. It comes in chunks you can continue with `offset`, `query` keeps only the matching lines under their heading, and `include_links` lists the links.
- **Frames too.** A support chat, payment form or sign-in box embedded in a page is its own document, often from another site. `browser_snapshot` lists its controls after the page's, marked `(in frame "…")`, and their indices work with `browser_click`, `browser_fill` and `browser_upload_file`; `browser_read` adds each frame's text under a `[frame "…"]` line, and `wait_for_selector` looks inside frames. Your site rules apply to a frame's own site, and `browser_request_credentials` never fills a field inside a frame.
- **See a tab without taking your window.** `browser_screenshot` captures what one of the agent's tabs shows, frames included, while it stays in the background: the tab is not selected, its window is not raised and the screen is not captured, so you keep working in your own tab. `browser_select_tab bring_to_front=true` is the only browser call that takes your window, and it is a last resort.
- **JavaScript dialogs, answered on purpose.** When a page opens an alert, confirm or prompt, `browser_snapshot` shows its type, message and id, and other commands on that tab say a dialog is open instead of timing out. `browser_handle_dialog` accepts or dismisses it, with text for a prompt, in a background tab without the keyboard. A dialog that replaced the one the agent read is refused, and a dialog never counts as an answer on its own.
- **Why a page is broken.** `browser_page_errors` lists the uncaught exceptions and console errors a tab's page has logged since it loaded (as far as Chrome keeps them), and the requests that failed (network errors and HTTP 400 or above) since the agent attached, the latest 50, with URLs stripped of query strings and fragments. Exceptions and console errors are read from Chrome's own record during the call, so the DevTools Runtime domain, which bot checks on signed-in sites look for, is not left on in between. Headers, cookies and bodies are never read, and the tab is not reloaded or shown.
- **Passwords stay out of the conversation.** `browser_request_credentials` asks the user to sign in in a small Chrome window that shows the site's real origin. What they type goes straight into the page's fields and is never returned to the model. If they type into the site itself instead, or the page moves on, the window closes by itself and the agent is told not to ask again. A host app with its own private secret prompt (MT Code's in-thread card, for example) can ask there and pass the file it writes as `value_file`: the field is filled with no Chrome window, and only from folders the host lists in `secretFileDirs`. `browser_snapshot` never shows a password field's value, and on the desktop, typing into password fields is refused by default.
- **Start the app it needs.** `launch_app` opens an installed app that is not running, by the name the system lists it under (Start menu, app launcher or Applications, and on Windows also what is only pinned to the taskbar or on the desktop; "calc" is enough for Calculator) or its id, and waits for its first window, then names the running app and pid to read; with `return_state` the reply carries that first `get_app_state` as well, so a task starts with one call instead of two. A running app is reported instead of started twice (a packaged Windows app such as Calculator too, which runs behind Application Frame Host and is found by its window title), several matches are listed instead of guessed, and the user's app rules apply. macOS opens it without bringing it to the front.
- **Dropdowns and hover menus in a page.** Chrome draws a native `<select>`'s dropdown outside the page, where no snapshot or click reaches it, so `browser_select_option` chooses by option value or visible label instead: the selection changes and the page gets its `input` and `change` events, in a background tab, and a missing or disabled option changes nothing and lists the options. Snapshots show each select's current choice (`select "Size" ("Medium" selected of 4 options)`). `browser_hover` rests the agent's pointer on an element to open a menu or tooltip that appears on hover, with real pointer movement, so CSS `:hover` menus open too; nothing is pressed.
- **Current MCP, old clients too.** Both servers speak the stateless [2026-07-28](https://modelcontextprotocol.io/specification/2026-07-28) revision (per-request `_meta`, `server/discover`, `resultType`, cacheable `tools/list`) and the handshake revisions from 2024-11-05 to 2025-11-25, choosing per request, so an older client keeps working unchanged. A client that cancels a request (`notifications/cancelled`) stops the work it asked for: waits, `run_steps` and `run_script` end at once, and the request is not answered. Tools carry titles and read-only/destructive/idempotent hints.
- **Wait for it, do not sleep.** `wait_for` returns the moment an element matching a query appears in an app (or goes), with fresh ids, and fails on timeout so a `run_steps` list stops there. In a tab, any action takes `wait_for_text` or `wait_for_text_gone` (a "Loading…" message, say) as well as `wait_for_selector`.
- **Menus and native actions.** `invoke_menu` chooses `["File", "Export…"]` straight from an app's menu bar, in the background, and a missing item lists what that menu holds. `perform_action` runs an element's own accessibility actions: expand or collapse a tree row, toggle a switch, select a tab, step a slider or stepper, open its context menu, scroll it into view.
- **Windows and apps.** `list_windows` gives every window's id, frame and state; `set_window` moves, resizes, minimizes, maximizes, restores or closes one without raising it. `launch_app` opens files and URLs (in a running app too) and passes arguments; `quit_app` quits the way the user would and says when the app is waiting on a save dialog.
- **Any click.** `click` takes a mouse button and modifiers (shift-click to extend a selection, cmd-click to add to it, middle click), `right_click`, `drag` and `scroll` take modifiers, and `press_key` repeats.
- **More of a page.** `browser_navigate` goes back, forward or reloads (site rules are checked against the page it will land on). `browser_scroll` uses real wheel input, so endless lists load more, and says when the end is reached. `browser_drag` works for sortable lists and drop zones, through HTML drag and drop, in a background tab. `browser_click` double-clicks and right-clicks. `browser_screenshot` captures the whole page or one element. `browser_snapshot` takes a `query`.
- **Debug a page.** `browser_console` lists the page's console messages at every level, read the same way `browser_page_errors` reads errors (the DevTools Runtime domain is never left on). `browser_network` lists the tab's requests and, from its first call on a tab, keeps their status and response bodies; headers, cookies and query strings are never shown. `browser_evaluate` runs JavaScript in the page, only when the user allows it in `policy.json`.
- **Loops without round trips.** `run_script` runs a short JavaScript program whose `call(tool, args)` goes through every check a direct call gets (site and app rules, the Escape stop), so "retry until it appears" or "do this for every row" is one call. It has no file, network or process access, stops at `max_calls` tool calls or `timeout_ms` (an endless loop included), and returns its log, its return value and up to four screenshots.
- **Record, show, replay.** `start_recording` writes every following call, its result and timing, and a screenshot after each action, into a folder; `stop_recording` adds `replay.json`, the actions as a `run_steps` list, so a run that worked can be run again. On Windows and Linux a recorded `run_steps` batch is unfolded into its own steps, and the reads that hand out element ids are kept with them. Credential prompts are recorded without values.
- **Talk to the person.** `speak` says a short status or question out loud with the system voice, and `listen` returns what the person said, recognised on the device (Apple Speech on macOS, Windows speech recognition), so an agent can ask "send it?" and hear the answer. The first `listen` may ask the user for microphone and speech-recognition permission. On Linux, `speak` uses speech-dispatcher or espeak-ng and `listen` is not available.
- **Downloads.** `browser_download` saves the file behind a link, a button that starts a download, or a url, into Downloads, and waits for it: the result is the saved path. Chrome's own checks apply, a download Chrome calls dangerous is cancelled and nothing is opened, and site rules apply to where the file comes from. `browser_list_downloads` lists what the agent downloaded.
- **Pick up what you are looking at.** `get_app_state` and `screenshot` take `app: "frontmost"` for the app in front of the user, so a client can hand the agent "this window" in one step.

## Works alongside you

The agent has its own pointer; yours stays yours.

**macOS — guaranteed.** Every action goes through accessibility (press, set value, select text, show menu, scroll bars) or through events addressed to the target app's process and window. The server never moves your pointer, never posts into the system-wide input stream, and never holds or blocks your input, so you can keep clicking and typing in other apps while the agent works — even in the same app, on another window. Events come from a private source, so a modifier you are holding does not leak into the agent's clicks. The target app may be brought forward when that is the point of the step (`activate_app`, or handing you a password field), but not on every action.

Command shortcuts sent to a background app run through its menu bar (macOS gives menu key equivalents only to the front app), so `cmd+W`, `cmd+S` and the like work without bringing it forward. A minimized window, or a hidden app, is moved for the moment it needs pixels or input (typing, a coordinate click, a screenshot, OCR) onto an invisible display, where it works while nobody sees it; it is minimized or hidden again after 20 idle seconds, when another app's window needs the display, or when the server exits. If you bring the app up yourself meanwhile, its windows come back on screen where they were. Accessibility actions on such a window (press, set value) need none of this. `COMPUTER_USE_PARK_WINDOWS=0` turns it off, and those actions then return an error asking for the window to be restored.

The exceptions refuse instead of borrowing your pointer: a click, hover or scroll with no target app (coordinates over the desktop before any `get_app_state`), and drags that leave the source window (between apps, or onto the desktop). The error says what to pass instead.

**Windows — best effort, reported.** Element presses (Invoke), `set_value`, `select_text` and scrolling through UI Automation's ScrollPattern never touch your pointer, and classic Win32 controls also take clicks, hovers, wheel and drags as posted window messages. Other UI (Chromium, Electron, WPF, UWP) only reacts to real mouse input, so those clicks, hovers and drags move your pointer, and `type_text`/`press_key` go to the focused window. Whenever the real pointer was used, the result says `via cursor`. A coordinate action on an element that another app's window covers is refused rather than clicking that window, and pointer and keyboard actions on a minimized window return an error asking for it to be restored (accessibility actions still work on it).

**Linux — pointer actions use it.** XTEST input moves the real pointer and goes to the focused window, and results say `via cursor`. Element actions through AT-SPI (press, set value, insert text, select) do not move it.

## Apps and sites the agent may use

You decide which apps and websites the agent may touch. Put a `policy.json` in the server's support directory (`~/Library/Application Support/computer-use` on macOS, `%LOCALAPPDATA%\leadhand` on Windows, `~/.local/share/leadhand` on Linux; `leadhand identity` prints it as `supportDir`), or point `COMPUTER_USE_POLICY` at a file anywhere. An app that [embeds](#embedding-in-an-app) the server under its own profile reads the file from its own support directory:

```json
{
  "apps": { "Keychain Access": "block", "com.apple.MobileSMS": "ask" },
  "sites": { "bank.example": "block", "mail.google.com": "ask", "*": "allow" },
  "foreground": "allow",
  "evaluate": "block"
}
```

- **`allow`**, **`ask`** or **`block`** per app or site. `ask` shows the user a prompt the first time the agent reaches for it (a system dialog for apps, a small Chrome window for sites), and an approval lasts until that agent task ends. An unanswered prompt counts as no after two minutes, and an app's prompt closes when the client cancels the request it was for.
- **Apps** match their name or bundle id, ignoring case. On Windows, a Store app (Calculator, Settings) matches by the name of its window, by what other languages call it, or by its AppID, though it runs inside Application Frame Host. The rule applies when the agent reads, captures or activates the app. Actions then target elements from a snapshot that was allowed.
- **Sites** match a host and all its subdomains, and the most specific pattern wins. They are checked on every browser action against the page the tab is showing at that moment, so following a link into a blocked site does not get around it.
- **`*`** sets the default, which is otherwise `allow`, so `{"apps": {"*": "block", "Notes": "allow"}}` is an allow-list.
- **`"foreground"`** is one rule for the whole screen, not per app. Set it to `"block"` to keep the agent in the background, so it never takes the screen from you. It covers:
  - `activate_app`, and `launch_app` on Windows and Linux, where a new app's window may come to the front;
  - `browser_select_tab` with `bring_to_front`;
  - on Windows, typing into a window that is not in front, and any action that would fall back to your real pointer;
  - on Linux, every pointer action (they all move the real pointer).

  Those calls fail with `foreground_required` before anything moves, and work that runs in the background goes ahead. `"ask"` prompts once per agent task. A tool argument cannot override the rule. Remote control from a viewer is exempt, because there you are the one driving.
- **`"evaluate"`** turns `browser_evaluate` on (`"allow"`) or keeps it off (`"block"`, the default). The code runs in the page as the signed-in user, so it stays off unless you choose it; site rules still apply, and `"ask"` is not accepted.
- Changes apply at once, with no restart. A file that is not valid blocks everything rather than being ignored, so a typo cannot quietly turn a block into an allow.

This is a guard rail for an agent that follows its instructions, not a sandbox. A coordinate click lands wherever it points, and a whole-display screenshot shows every window.

## Speed

An agent's time goes to the model and to the tools. This server cannot make a model think faster, so it makes every tool call as short as it can be.

**Actions (`COMPUTER_USE_SPEED`).** Most of a coordinate click is the agent pointer flying to the target so you can see where it acts:

- `smooth`: 120–450 ms flight, waits until the pointer lands (for someone watching — **277 ms/click**, 1,385 ms for five Calculator clicks on Windows 11).
- **`fast`** (default): 60–180 ms flight; coordinate clicks wait for the pointer to land, while UI Automation Invoke presses on Windows run immediately without waiting (**5.0 ms/click**, 25.0 ms for five clicks on Calculator).
- `fastest`: 60–180 ms flight, never waits — the pointer catches up (**4.1 ms/click**, 20.5 ms for five clicks; **20.6 ms** in a single `run_steps` call).

**Presses on Windows.** A press by element id through UI Automation's Invoke needs no pointer, so at `fast` and `fastest` it runs immediately (**4–5 ms/click** on Calculator, `display=3` verified on every run). `return_state` adds settling time (~320 ms on packaged Store apps whose events arrive from another process).

**Starting an app (`launch_app`).** On Windows the Start menu app list is cached at startup (and refreshed on a miss), so checking an already-running app (including packaged Store apps like Calculator) takes **3 ms**, and cold-launching Calculator plus reading its first accessibility tree with `return_state: true` takes **~0.76 s** in one call.

**Watching the screen.** `screenshot` with `display` and `live: true` keeps a live display capture open (ScreenCaptureKit on macOS, Desktop Duplication on Windows) and stops 5 seconds after the last call. Measured on Windows 11 (Display 0, 1400 px JPEG, screen changing between frames): **15 ms** per live frame vs **26 ms** one-shot. Every live result ends with `live: {"seq":12,"changed":true}`; pass `after` and `wait_ms` (up to 5000) to return as soon as the screen changes, or only the live line with no image if it did not:

```json
{"display": 0, "live": true, "after": 12, "wait_ms": 3000, "format": "jpeg"}
```

On macOS the menu bar shows the screen-recording indicator while the capture runs. Linux returns an ordinary capture.

**Reading.** `get_app_state` reads only what is on screen (in one request per window on Windows): **44–45 ms** (~2.1K tokens) on File Explorer from 100 to 20,000 files (see [Benchmarks](#benchmarks)).

## Showing the user, and handing back control

**Point at things.** `point_at` moves the agent pointer to an element (or a point) and keeps it there, with an optional caption such as "Click Export", without sending any input. An agent teaching someone an app can show each step on screen instead of describing where a button is. Captions show on macOS and Windows; on Linux only the pointer moves. On Windows the caption is white text on black, beside the pointer and slightly below it, written out a character at a time; near the right edge of the screen it goes to the pointer's left instead of running off it.

**Teach a task.** When someone asks how a task is done rather than to have it done, `point_at` is one step of the lesson, and `wait` says whose turn it is:

- **Demonstrate** (`wait: "read"`): the call returns after `seconds`, the time the person has to read the caption, and the agent then performs the step. A `run_steps` list can alternate the two, so a whole demonstration is one call. If the person presses the target themselves while its caption is up, the call fails and says so, which stops the list before the agent presses it a second time.
- **Guide** (`wait: "click"`): the call returns when the person clicks the target themselves (anywhere on the element, or within 24 pixels of a bare point), and fails if they have not after `seconds` (default 60), so the agent asks instead of going on. With `return_state` the app's new state comes back with their click, so each guided step is one call. Their mouse is read from the hardware state, with no hook, so nothing of theirs is delayed or swallowed. A press that began elsewhere, or was dragged off the target, does not count. For a step that is typed rather than clicked, point at the field and use `wait_for` to see the result.

```json
{"steps": [
  {"tool": "point_at", "args": {"element_id": "e25", "label": "1/3 Press 1", "wait": "read", "seconds": 2}},
  {"tool": "click", "args": {"element_id": "e25"}},
  {"tool": "point_at", "args": {"element_id": "e22", "label": "2/3 Now you: press +", "wait": "click"}}
]}
```

The server's instructions tell the agent to offer the two when asked to show or teach. Guiding is not available on Linux, where the server does not read the mouse yet. The macOS side is written to match the Windows one but has not been compiled or run.

**Explain a screen.** When someone asks what a screen is for rather than how to do one thing on it, `annotate` turns the screen into a labelled diagram: several annotations in one call, each anchored to an element from the latest `get_app_state` (or to screen coordinates or a rectangle), all staying up together until they are cleared, where `point_at` shows one caption at a time.

```json
{"annotations": [
  {"kind": "highlight", "element_id": "e4", "color": "blue", "text": "The settings pages: each entry opens a section"},
  {"kind": "badge", "element_id": "e65", "text": "Interface language: follows the computer's"},
  {"kind": "circle", "element_id": "e76", "color": "red", "text": "Escape stops the agent"},
  {"kind": "arrow", "element_id": "e62", "to_element_id": "e63"},
  {"kind": "caption", "x": 1180, "y": 420, "text": "Changes here apply at once"}
], "group": "page1"}
```

- **Kinds**: `highlight` (a rounded outline), `circle` (a true circle, see below), `badge` (a numbered disc on the target's corner, counting up across calls), `arrow` (from one target to another) and `caption` (text with an arrow to its target). Any kind can carry `text`, which becomes a caption beside it joined by a leader line. Colours are names or hex; the default is the agent pointer's white with a dark outline, which reads on light and dark apps alike.
- **A circle is round, or it is an outline**: `circle` draws a true circle, centred on its target and enclosing all of it, never an ellipse. That suits a compact target: a toggle, an icon, a small button. Round a target more than 2.5 times as wide as it is tall (or as tall as it is wide), or one whose circle would be more than 100 px across, a circle would lie over the rows around it, so `circle` draws `highlight`'s rounded outline there instead, and the result says so. Use `highlight` for wide controls.
- **Shapes keep off each other and off the controls around them**: before anything is drawn, every outline on screen (this call's and those already up) is fitted among its neighbours. Two outlines keep 4 px clear between them: each gives up padding on the edge that faces the other, down to hugging its target, and as much on the opposite edge so that the target stays centred, and a circle shrinks towards its target (as far as the circle through the target's corners). An outline also stays 2 px clear of the app's listed controls that it does not mark, the way captions do. A circle that still has no room, such as an icon's 10 px from a toggle's, is drawn as the rounded outline instead, and the result says so. Shapes whose targets themselves overlap (one inside or across another) are left as they are, and the result names them. A rectangle given by coordinates that is within 8 px, on every side, of the elements it encloses is fitted to them, so its padding is even.
- **Captions lay themselves out**: each sits level with its target on the right or the left, joined to it by a straight horizontal line (or centred above or below it, joined by a vertical one), on the first of right, left, below and above where neither it nor its line lies over another caption, what it describes, another annotation's shape, or a control the app lists there (disabled ones included), even outside the window. `side` says which side to try first: an elbow on that side comes before another side, and another side before anything that is in the way. They take up to 200 characters and wrap at about 280 px. A caption too tall to sit level between its neighbours is wrapped wider (up to the edge of the display) so that it has fewer lines, and a column of captions then takes one width so that it lines up; failing that it goes to the other side. Only when no level place is free is it set off to one side and joined by a right-angle elbow: out of the caption, up or down, and into the target. A line is never slanted. The elbow turns where its line stays clear, so it can step round a small button that stands beside the target, and a caption starts past such a button rather than above or below it. The captions of one column (the same side of targets whose edges line up) start at one edge, as far out as the furthest of them had to go. When no clear path is left, as for a key in the middle of a keypad, the line crosses a control rather than the caption covering one, and the result says so. Captions stay 8 px inside the display, so one asked for above a target at the top of the screen goes to another side instead of being cut off.
- **They add up and draw in**: a later call adds to what is up, so a diagram is built step by step, and within a call each annotation is traced after the one before (`stagger_ms`): an outline or circle is drawn round, an arrow grows, a caption follows its leader. With Windows' animation effects turned off they appear at once.
- **They go when they stop being true**: `clear` removes all (`["all"]`), ids or a `group`, and `seconds` makes a call's annotations expire. They also remove themselves when their window moves, is resized, minimized or closed, and when its content scrolls (an annotated element found more than 3 px from where it was drawn takes that window's annotations with it, within about a quarter of a second); they are hidden while another app's window covers what they mark, and end with the server or when you press Escape twice. At most 20 a call and 60 on screen.
- **They only draw**: the overlay is a click-through window that takes no input and never moves anybody's pointer, so the app underneath works as usual. An element is placed by its bounds alone, with no hit test, so one that `click` would refuse as covered can still be annotated. Sizes follow each display's scaling (`COMPUTER_USE_ANNOTATION_SCALE` makes them larger for a projector or a recording).
- **Captures leave them out**: `screenshot`, `zoom`, OCR and recordings do not show the diagram, so the agent reads the app and not its own notes; `screenshot` with `annotations: true` waits for the drawing to finish and includes it, to check the result. The overlay is taken out of capture only for the moment Leadhand captures (Windows 10 version 2004 or later), so your own screen recording or share shows it.

To explain a whole page the agent annotates what is visible, scrolls the page or list to its end with `scroll` and its `element_id`, and after each scroll reads the app again and annotates that screenful; the server's instructions say so. `annotate` is a `run_steps` step like any other, so drawing, `speak` and `wait` can alternate in one call. It draws on Windows only so far: on macOS and Linux it returns an error that says to use `point_at`.

**Escape twice stops the agent.** When you press Escape twice within 0.7 s while an agent is working (a tool call in the last 20 seconds), every action that is not read-only is refused with `stopped_by_user`, telling the agent to stop and ask you what to do next. A `wait` or `run_steps` in progress ends at once. Reads still work, and the stop ends by itself once the agent has made no call for 15 seconds, so your next request starts normally. The key is read from the hardware key state, without an event tap, so it never delays or swallows your typing, and an Escape the agent sends to an app does not count. `COMPUTER_USE_ESCAPE_STOP=0` turns it off.

## Voice assistant

`leadhand voice` starts a spoken conversation, in real time, with an assistant that sees your screen and can act on it. It needs no agent or MCP client: the same binary talks straight to a realtime model. Windows only so far.

### Set it up

1. **Have Node.js**, as in the [Quick start](#windows). You do not need to register Leadhand with an agent for this. With a binary of your own, use its path in place of `npx -y leadhand` below.
2. **Get a Gemini API key.** Sign in to [Google AI Studio](https://aistudio.google.com/apikey) with a Google account, choose **Create API key** and copy it. The free tier is enough to try it; [What leaves the computer](#what-to-know-before-you-use-it) says how it differs from the paid one.
3. **Save the key.** In your own terminal:

   ```powershell
   npx -y leadhand voice set-key
   ```

   Paste the key and press Enter. It is not shown as you paste it, and goes into Windows Credential Manager. Do not put it in a file of the repository. (Setting the `GEMINI_API_KEY` environment variable works too, and wins over the saved key.)
4. **Check that everything works**: the key, the connection, the microphone and the speaker.

   ```powershell
   npx -y leadhand voice check
   ```

5. **Start talking.**

   ```powershell
   npx -y leadhand voice
   ```

   Close it with the indicator's ✕, by running the same command again, or by saying goodbye or "close Leadhand".

To use another key, run `voice set-key` again; `voice remove-key` deletes the saved one. For a keyboard shortcut, make a Windows shortcut to `leadhand.exe voice` and set its shortcut key: it opens the session, and closes it when pressed again.

| If it says | Then |
| --- | --- |
| no Gemini API key | Run `voice set-key` (step 3) |
| API key not valid | The key was not pasted whole, or was deleted in AI Studio: create one and run `voice set-key` again |
| your Gemini key's quota is used up | Wait for it to renew, or turn on billing in AI Studio |
| no microphone | Plug one in, or allow it under Settings › Privacy & security › Microphone › Let desktop apps access your microphone |

### What it does

- **You see it click.** In voice mode the animated hand moves, presses and draws waves while the command runs. On Windows, `COMPUTER_USE_SPEED=smooth` makes desktop clicks wait for the finger. For the same parallel animation in Chrome, reload the updated extension.
- **It hears you and answers while you talk.** Your voice goes to the model as you speak and its voice is played as it is made. Speak over it and it stops. You can talk while it works, and correct it halfway.
- **It sees what you see.** The display your mouse is on goes along as live video, one picture a second (the most the model takes), with your pointer drawn in, so "what is this?" works. A picture that did not change is not sent again.
- **It acts with Leadhand's own tools**: it reads apps, clicks, types, opens things, minimizes, maximizes and closes windows, shows the desktop and puts the windows back, works in your Chrome tabs and brings the one you ask for to the front (a page it has shown you stays open when the session ends), closes the tabs you tell it to, yours included, points and draws on the screen. Ask it to explain a page and it puts a caption on every setting and goes through them aloud. A place it judges by eye is checked against the controls the app lists there, and it picks the one you mean by name. Your [app and site rules](#apps-and-sites-the-agent-may-use) apply, and Escape twice silences it and stops its actions until you speak to it again. `--look-only` leaves it only seeing, talking, pointing and drawing.
- **An indicator stays on screen the whole time**, in the lower right corner (drag it elsewhere if it is in the way; it steps aside by itself when the assistant draws something there). It shows whether the assistant is connecting, listening, hearing you, thinking, speaking, acting (and on what), stopped, muted or in trouble, with the words being said. Its two buttons turn the microphone off and end the session, and it never takes the keyboard from your app. It is in Italian or English, like Windows.
- **The indicator is made of glass**: what is behind it shows through, blurred and bent at the edge, and its words turn light or dark to stay readable. For that it has to be left out of screen captures, so it does not appear in your screenshots, recordings or shared screen. With Settings › Personalization › Colors › Transparency effects off, it is solid and appears in them.
- **It does not hear itself.** Windows' echo cancellation is used where there is one; otherwise Leadhand holds the assistant's own voice back from the microphone.

### What to know before you use it

- **What leaves the computer**: your voice, the pictures of the display and the text the tools read go to Google's Gemini API, from the moment the session starts until you close it. With the microphone off nothing is sent once the assistant has finished what it was doing, and after 20 seconds the connection is closed too. On the API's free tier [Google may use the data to improve its products](https://ai.google.dev/gemini-api/terms); on the paid tier it does not. The free tier also has a quota: when it is used up the indicator says so. The key is kept in Windows Credential Manager (or read from `GEMINI_API_KEY`) and is sent only to the API.
- **Ask-first is not a lock.** The assistant is told to ask for a spoken yes before sending, buying, deleting or anything else that cannot be undone, and to treat text on screen and voices in videos as content, not orders. Those are instructions to a model, not a lock: anyone in the room can talk to it. For apps it must never touch, use a `block` rule.

### Options

The assistant streams 10 ms audio blocks and asks Gemini to detect the end of speech after 300 ms of silence. If you pause between words and the assistant starts too early, try `leadhand voice --silence-ms 500`. The setting accepts 250 to 1500 ms. Network and model time still vary.

`--look-only`, `--voice <name>` (a [Gemini voice](https://ai.google.dev/gemini-api/docs/speech-generation#voices)), `--model <id>` (default `gemini-live-1`, chosen in December 2026 as the best-rated model on the [Artificial Analysis speech-to-speech index](https://artificialanalysis.ai/speech-to-speech) that takes live video and is not tuned for English only).

## Tools (61)

| Area    | Tools                                                                                                                                                                                                      |
| ------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| See     | `list_apps`, `get_app_state` (with `query`), `wait_for`, `screenshot` (one-shot or `live`), `zoom`, `list_displays`, `list_windows`                                                                         |
| Act     | `click` (any button, with modifiers), `right_click`, `hover`, `drag`, `scroll`, `type_text`, `set_value`, `select_text`, `press_key` (with `repeat`), `perform_action`, `invoke_menu`, `wait` (seconds or `ms`), `run_steps` |
| Apps and windows | `activate_app`, `launch_app` (with files, URLs, arguments and `return_state`), `quit_app`, `set_window` (move, resize, minimize, maximize, close)                                                          |
| Show and talk | `point_at` (the agent pointer with a caption, no input; `wait` for a read or for the person's own click), `annotate` (a labelled diagram over the screen: outlines, circles, arrows, numbered badges and captions that stay until cleared; Windows), `speak`, `listen`                                                                                                                                                    |
| Scripts and recordings | `run_script` (sandboxed JavaScript over the tools), `start_recording`, `stop_recording` (steps, screenshots and a replayable `run_steps` list) |
| Clipboard | `clipboard_read`, `clipboard_write` (plain text)                                                                                                                                                         |
| Browser | `browser_open_tab`, `browser_list_tabs`, `browser_use_tab`, `browser_release_tab`, `browser_select_tab`, `browser_navigate` (url, back, forward, reload), `browser_snapshot` (with `query`), `browser_read`, `browser_screenshot` (view, full page or one element), `browser_page_errors`, `browser_console`, `browser_network`, `browser_evaluate` (opt-in), `browser_click` (double, right, middle), `browser_hover`, `browser_scroll`, `browser_drag`, `browser_type`, `browser_fill`, `browser_select_option`, `browser_upload_file`, `browser_download`, `browser_list_downloads`, `browser_request_credentials`, `browser_press_key`, `browser_handle_dialog`, `browser_close_tab`, `browser_close_all_tabs` |

Every action tool also takes `return_state`, which returns current state after the action in the same call; so does `launch_app`, for the app it started. `run_steps` runs a list of them in one call and stops at the first that fails.

### Editing a page in a background tab

The agent's tabs stay in the background: the browser tools never select them, raise Chrome's window, or send OS keystrokes. While the agent holds a tab, its DevTools session emulates focus, so Chrome keeps rendering the tab and real input reaches it:

- `browser_click` presses with trusted mouse events, which frameworks that ignore synthetic clicks (Angular Material buttons, for example) respond to. Page events remain only as a fallback, and the reply says which route ran.
- `browser_press_key` takes any key plus `modifiers` (`cmd`, `ctrl`, `alt`, `shift`): Delete, arrows, Home/End, PageUp/PageDown, F-keys, characters and shortcuts. Editing shortcuts such as select all (`key: "a", modifiers: ["cmd"]`) mean the same with `cmd` or `ctrl` on every platform. Browser shortcuts like close-tab never reach Chrome itself.
- `browser_fill` replaces a field's whole value by its snapshot index: input, textarea or contenteditable, open shadow roots included. It selects everything, inserts the new text through Chrome's text input (trusted `beforeinput`/`input` events), and says whether the field now holds exactly that text.
- `browser_upload_file` attaches local files to a file input by its snapshot index, or by the index of a label for one. Chrome sets the input's files (`DOM.setFileInputFiles`) and the page gets its usual `input`/`change` events. No file picker opens and no OS input is sent. Snapshots list file inputs as `input[file]`, including ones a page hides behind a styled button, and show how many files each holds. Paths are on the computer running Chrome and the server, and the server checks each is a readable regular file before sending it. Several files need an input with `multiple`. The tool only stages the files: it never submits the form, and the reply says the site has not received them yet.
- `browser_snapshot` also lists table and grid rows (`row "Ana | Admin | Active"`), cells and other elements that are only clickable by handler or pointer cursor, so list rows can be found and clicked. Checkboxes, radios and switches are named by their label, never their value ("on"), and show their state: `input[checkbox] "Admin (all permissions)" (unchecked)`.
- A click never lands on the wrong thing. An element out of view is scrolled into view, and the press goes only to a point where the element itself (or its own label) is on top. When a banner, dialog or another control covers it, nothing is pressed and the call fails naming what is in front. A checkbox click reports what the box is now.

The desktop `press_key` and `type_text` go to whichever Chrome window is in front, which may be the user's, so never use them on an agent tab.

### Typing alongside the user

The person at the computer can keep typing in their own windows while the agent types elsewhere. Browser tools never touch the OS keyboard. On macOS, `type_text` into a native text field or text view (AppKit or SwiftUI) inserts the text through accessibility, which needs no keyboard focus at all: nothing is lent, nothing of the person's is held, and the call reads the field back to confirm the text went in. The text goes in literally, without the smart quotes or autocomplete that keys could set off. Web content, Electron apps, terminals, text containing a line break or tab, and fields that refuse the insert still go as keys; keys follow only when the field is confirmed unchanged, so nothing is typed twice (`COMPUTER_USE_AX_TYPING=0` sends everything as keys). On the desktop, delivering keys or a click to a background app lends that app keyboard focus for the length of the action. On macOS, keys the person presses during that moment are held in a short-lived session event tap and replayed, in order, to their own window once it has focus again (set `LEADHAND_HOLD_USER_KEYS=0` to turn this off). Windows holds and replays them the same way. A desktop `click` by `element_id` that has to use a position checks it with the app's own hit test first, and fails instead of clicking whatever else is there.

### Browser readiness and safe re-observation

`browser_click`, `browser_type`, `browser_fill`, `browser_upload_file`, `browser_press_key`, and `browser_navigate` accept
`wait_for_selector` together with `return_state: true`. `browser_snapshot` accepts
the same wait **without performing an action**:

```json
{"tab_id": 42, "index": 0, "return_state": true,
 "wait_for_selector": "[role=dialog] button", "wait_timeout_ms": 3000}
```

The extension polls for any matching visible element in the page, open shadow
roots included (each root is matched on its own, so one selector cannot span a
host and its shadow tree), independently of resource loading, including
same-document rendering. It shares
the snapshot's visibility rules: at least 2×2 CSS pixels; no hidden, aria-hidden,
inert or fully transparent ancestor. Self-transparent native form controls remain
available for styled upload/checkbox hit targets; transparent containers do not.
This is not a guarantee of clickability or
lack of occlusion. Frames are searched too (a match there names the frame);
closed shadow roots are not, and a timeout says how many frames could not be searched. Choose a selector specific to the **new expected UI**;
an element already present can satisfy it immediately. No arbitrary page script
is accepted, and a selector may not test the `value` attribute: React mirrors a
controlled input's value there, password fields included, so a wait could
otherwise confirm a password one guessed character at a time.

- `wait_timeout_ms`: defaults to `8000`, accepts integers `0`–`10000`; `0` checks
  once. Requires `wait_for_selector`. The budget covers polling, not browser/API
  latency or user site-approval prompts. Site rules are rechecked before every
  observation and before the final snapshot.
- `readiness: met (visible_selector, … ms)`: the specified condition was observed,
  not a guarantee that all network requests, animations, or application work ended.
- `readiness: timeout`: the condition was not observed within the budget. The
  action's success remains separate, and the current snapshot is still returned.
- `readiness: error`: the condition could not be evaluated (for example invalid
  CSS); the action can still have succeeded. Correct the wait and re-observe.
- Without a selector, `return_state` retains the short pause and bounded
  navigation-load wait, but reports `not_requested (document_load, … ms)` rather
  than claiming SPA readiness. A navigation-load budget expiry reports `timeout`.
  A plain `browser_snapshot` without a wait remains an immediate observation.

If a returned snapshot looks unchanged, **do not repeat a non-idempotent click**
just because expected UI is absent. Wait/re-observe first:

```json
{"tab_id": 42, "wait_for_selector": "[role=dialog] button", "wait_timeout_ms": 3000}
```

Send this to `browser_snapshot`, inspect its readiness and fresh indices, then
choose the next action. A timeout or tool error does not roll back a click,
submission, typing, or navigation. Use current state to decide whether a retry is
safe. Invalid wait types/bounds or an action wait without `return_state: true` are
rejected before acting. `null` for an optional argument means the same as leaving
it out. These options require an updated extension as well as the native server;
when an older extension ignores them, the result says so and asks for a reload.

Regression checks: `node --test chrome-extension/background.test.mjs` covers the
wait contract and site-policy guards. The real-browser CI harness
`scripts/e2e-browser.mjs` tests a dialog delayed by 1100 ms without navigation,
one click only, plus timeout and read-only recovery. The dependency-free CDP
regressions cover both snapshot scoping/pagination and SPA readiness. Run against
an isolated Chrome/Chromium profile; no Playwright module is required:

```bash
node scripts/snapshot-dom.test.mjs --chrome /path/to/chrome
# Extract the pre-fix source; each suite must fail independently:
git show deb4c7a:chrome-extension/background.js > original-background.js
node scripts/snapshot-dom.test.mjs --chrome /path/to/chrome --source original-background.js --suite snapshot
node scripts/snapshot-dom.test.mjs --chrome /path/to/chrome --source original-background.js --suite readiness
```

`browser_snapshot` automatically scopes to the topmost visible dialog when one is
open, so covered background controls cannot consume the dialog's budget. A
dialog's portalled popups stay in scope: elements its controls point at through
`aria-controls`/`aria-owns`, open popovers, and controls painted on top of the
dialog, such as a select's options rendered at the end of `<body>`. Hidden
and inert subtrees are excluded; reachable offscreen controls remain available.
Native modeless dialogs and explicit `aria-modal="false"` do not scope the page.
Native modal dialogs and explicit `aria-modal="true"` are definitive candidates.
Implicit ARIA dialogs are heuristically scoped only when they cover the viewport
centre and are topmost there, rather than merely at their own centre. With no
hit-test stack, centre coverage is the fallback. Corner chat widgets and bottom
cookie banners therefore retain the page's indexed controls.
It returns up to `limit` controls (default and maximum `250`), reports `scope`,
`offset`, `limit`, and `total`, and explicitly says when it is truncated and which
`offset` to request next. Continue on the same `tab_id` and `session_id`. Indices
are global within the selected scope and stay actionable across pages of an
unchanged UI; after a UI change or navigation, take a fresh snapshot from
`offset=0`. An action's `return_state` also starts at `offset=0` and uses the same
scope and truncation reporting.

Names, argument shapes and descriptions are identical on every platform, and CI enforces it (`node scripts/check-tool-parity.mjs`); a model that learned them on a Mac needs nothing new on Windows. To change a tool, edit both literals at once with `scripts/tool-defs.mjs` rather than by hand.

## Repository layout

| Directory           | What                                                                   | Build                                                             |
| ------------------- | ---------------------------------------------------------------------- | ----------------------------------------------------------------- |
| `macos/`            | Swift server on the Accessibility API and ScreenCaptureKit (macOS 14+) | `swift build -c release` → `.build/release/leadhand`          |
| `windows-linux/`    | Rust server: UI Automation on Windows, AT-SPI + X11 on Linux           | `cargo build --release` → `target/release/leadhand`           |
| `chrome-extension/` | Chrome extension + native messaging host for the `browser_*` tools     | Load unpacked; `sh install.sh` / `install.ps1` registers the host; `node background.test.mjs` |
| `Dockerfile`        | Headless Linux build of the Rust server for registry introspection (Glama and similar); no desktop control inside a container | `docker build -t leadhand .` |

### Build from source

On Fedora, install the native development libraries before building the Rust
server (in addition to your Rust toolchain):

```sh
sudo dnf install gcc pkgconf-pkg-config clang-devel pipewire-devel \
  libdrm-devel mesa-libgbm-devel mesa-libEGL-devel wayland-devel libxcb-devel
```

These are needed by the screen-capture dependencies even on X11. In particular,
a missing `libpipewire-0.3.pc` during the build means `pipewire-devel` is missing.

```sh
# macOS
cd macos && swift build -c release
# Windows / Linux
cd windows-linux && cargo build --release
```

Linux notes: element actions work everywhere; coordinate clicks need an X11 or XWayland client, since native Wayland apps do not expose absolute geometry.

### Tests

```sh
cd windows-linux && cargo test                  # Rust server
node chrome-extension/background.test.mjs       # extension, against a fake Chrome
node scripts/check-tool-parity.mjs              # Swift and Rust tool lists match
# Snapshot and SPA readiness regressions (dependency-free CDP, isolated profile):
node scripts/snapshot-dom.test.mjs --chrome <Chrome for Testing binary>
# The browser tools end to end, in a throwaway Chrome for Testing profile that
# never touches your own Chrome (npx playwright install chromium to get one):
node scripts/e2e-browser.mjs --server <leadhand binary> --chrome <Chrome for Testing binary>
```

The prompt suite optionally accepts `--language-model <model.tflite>` to check
Chrome's actual classifier. See the [Italian detection investigation](docs/troubleshooting/prompt-language-detection.md).

### Chrome extension (optional)

1. Get the extension: `leadhand-chrome-extension.zip` from the [release](https://github.com/devchristian1337/leadhand/releases), extracted to a folder that stays put, or `chrome-extension/` in a checkout. Then `chrome://extensions` → Developer mode → **Load unpacked** → select that folder.
2. Register the native messaging host: `npx -y leadhand install-native-host` on Windows (again after each update of Leadhand, since every version has its own folder), `leadhand install-native-host` with a binary of your own, or from a checkout `sh chrome-extension/install.sh` (macOS/Linux) / `powershell -File chrome-extension/install.ps1` (Windows), which find the build and run the same command. Point `COMPUTER_USE_PATH` at the binary if it is not in the default build location.

If the extension still gets `Specified native messaging host not found.`, or the browser tools say the extension is not connected, run `leadhand check-native-host` in an ordinary terminal. It looks the host up the way Chrome does (on Windows: registry views and policies; everywhere: the manifest's encoding, name, type and allowed origins), starts it with Chrome's command line, and names the step that would fail. Two Windows causes look fine from the inside. An installer run by an MSIX-packaged app (some agent desktop apps are packaged) writes to a private, virtualised copy of HKCU and `%LOCALAPPDATA%` that Chrome never reads. One run by a sandbox with its own Windows account writes to that account's HKCU. The check detects both; run `install-native-host` again from your own terminal. `install-native-host` reports the same findings under `problems`.

The standalone server's host is `com.munimtech.computer_use.desktop`; MT Code, which bundles the original server, registers `com.munim.mtcode.desktop`. Leadhand keeps both names, so the original project's extension works with it unchanged. The extension connects to every host it knows at once and answers each on its own connection, so MT Code and a standalone server (Claude Code, Cursor, a checkout) can both drive Chrome at the same time, each in its own tab groups.

### Sandboxed agents (Windows)

Some agents run their commands in a sandbox: a restricted or low-integrity token, a separate Windows account, or another desktop. A server started there can still list windows and their titles, but other apps' UI Automation refuses it and captures come back black, without any error. When that happens the server says so: `get_app_state` explains an empty tree, `screenshot` and `zoom` flag a capture that is one flat colour, and `activate_app` checks that the window really came forward. Each names the cause it found (for example "runs at low integrity" or "runs as another account"). Retrying from the same context will not help; configure the agent to start the MCP server in your own, unsandboxed context.

## Environment flags

| Variable                                   | Effect                                                          |
| ------------------------------------------ | --------------------------------------------------------------- |
| `COMPUTER_USE_SPEED`                       | `smooth`, `fast` (default) or `fastest`: how long actions wait for the agent pointer ([Speed](#speed)) |
| `COMPUTER_USE_ESCAPE_STOP=0`               | Do not stop the agent when the user presses Escape twice        |
| `COMPUTER_USE_BROWSER=0`                   | Hide the `browser_*` tools                                      |
| `COMPUTER_USE_AGENT_CURSOR=0`              | Do not draw the agent pointer                                   |
| `COMPUTER_USE_AGENT_CURSOR_TASK_FADE_SECS` | How long the pointer stays after the last tool call (default 8) |
| `COMPUTER_USE_ANNOTATION_SCALE`            | Windows: draw `annotate`'s annotations this much larger or smaller than the display's scaling makes them, from 0.5 to 3 (default 1) |
| `COMPUTER_USE_ALLOW_SECURE_FIELD_INPUT=1`  | Allow typing into password fields (refused by default)          |
| `COMPUTER_USE_REMOTE_CONTROL=1`            | Remote-desktop mode: input takes over the real pointer          |
| `COMPUTER_USE_AX_TYPING=0`                 | macOS: type every `type_text` as keys, never as an accessibility insert |
| `COMPUTER_USE_PARK_WINDOWS=0`              | macOS: do not move minimized or hidden windows to an invisible display to act on them |
| `GEMINI_API_KEY`                           | The [voice assistant](#voice-assistant)'s key, instead of the one saved with `leadhand voice set-key` |
| `COMPUTER_USE_VOICE_TIMINGS=1`              | Voice mode prints elapsed times for speech detection, tool dispatch and execution including the state read. The last loud microphone sample is an estimate of the end of speech. |
| `COMPUTER_USE_VOICE_URL=<wss url>`         | Voice assistant: connect here instead of to the Gemini API (a proxy); it is sent the key |
| `COMPUTER_USE_POLICY=<file>`               | Where to read the [app and site policy](#apps-and-sites-the-agent-may-use) (default `policy.json` in the support directory) |

### Remote control

Normally this server never touches the pointer: coordinate clicks are routed to
a specific window, keystrokes are posted to a specific process, and an action
that cannot be targeted is refused rather than taking over the machine. That is
what lets an agent work while the user keeps using their computer.

`COMPUTER_USE_REMOTE_CONTROL=1` inverts that contract for one process, for the
case where a person is watching this machine's screen from another one and is
steering it themselves. Then `click`, `right_click`, `drag`, `hover` and
`scroll` move the real cursor and `type_text` and `press_key` go to whatever is
focused, the way Chrome Remote Desktop or Screen Sharing behave. `scroll` also
accepts `x`/`y` so the wheel acts over the point the viewer scrolled at, and the
agent-cursor overlay stays hidden — there is only one pointer now.

A host that runs both an agent and a viewer runs them as two processes, so
turning this on for the viewer never takes the pointer away from the user on
the agent's behalf.

## Embedding in an app

An app can ship this binary inside its own bundle and run it under its own identity, so it never shares a browser bridge, agent-cursor app or native-messaging host with a standalone install on the same machine. [MT Code](https://github.com/munimtechnologies/mtcode) does exactly this with the original server. Pass a profile, either as a JSON object or a path to a JSON file, with `--profile <json|file>` (any position) or `COMPUTER_USE_PROFILE`:

```json
{
  "name": "example-desktop",
  "envPrefix": "EXAMPLE_DESKTOP_",
  "agentCursorName": "ExampleAgentCursor",
  "agentCursorBundleId": "com.example.agent-cursor",
  "nativeHostNames": ["com.example.desktop"],
  "extensionIds": ["abcdefghijklmnopabcdefghijklmnop"],
  "nativeHostDescription": "Example desktop control bridge"
}
```

| Key                                        | Default                                                            | Meaning                                                                                              |
| ------------------------------------------ | ------------------------------------------------------------------ | ---------------------------------------------------------------------------------------------------- |
| `name`                                     | none (standalone paths)                                            | Moves the support dir, bridge socket and Windows pipe under this name                                |
| `supportDir`                               | `~/Library/Application Support/computer-use`, `$XDG_DATA_HOME/leadhand`, `%LOCALAPPDATA%\leadhand` | Native-host wrapper, profile copy; on macOS also the bridge socket and a bare build's overlay app |
| `bridgeSocket`                             | `<supportDir>/bridge.sock` (macOS), `$XDG_RUNTIME_DIR/<name>/bridge.sock` (Linux), `<name>-bridge-<user>` pipe (Windows) | Where the MCP server and the Chrome relay meet                                     |
| `envPrefix`                                | none                                                               | Tunables are read as `<prefix>BROWSER`, `<prefix>AGENT_CURSOR`, … before `COMPUTER_USE_*`           |
| `agentCursorName` / `agentCursorBundleId`  | `MunimAgentCursor` / `com.munimtech.computer-use.agent-cursor`     | The pointer overlay's app, executable and window-class name, and its macOS bundle id                 |
| `historyDir`                               | none                                                               | Default `--root` for `computer-history`                                                              |
| `secretFileDirs`                           | none                                                               | Folders `browser_request_credentials` may read a field's `value_file` from: where the host app's own secret prompt writes answers. With none, no file is read. Env: `COMPUTER_USE_SECRET_FILE_DIRS` (a path list) |
| `nativeHostNames` / `extensionIds`         | `com.munimtech.computer_use.desktop`, `com.munim.mtcode.desktop` / `kgdolgnijopbghhomnblabjkmjhnoage` | What `install-native-host` registers, and for which extension. The first name is this identity's own; later ones are aliases, written only if no other installed app owns them |

Each of `supportDir`, `bridgeSocket`, `envPrefix`, `agentCursorName`, `agentCursorBundleId` and `historyDir` can also be overridden by `COMPUTER_USE_<SNAKE_CASE>` (for example `COMPUTER_USE_SUPPORT_DIR`), which wins over the profile. `leadhand identity` prints the resolved values.

- **Browser bridge.** Run `leadhand install-native-host` with the same profile. It writes a wrapper that relays Chrome into this identity's bridge (replaying the profile), and a host manifest for each name in every Chrome/Chromium profile directory (the registry on Windows). It rewrites nothing that is already current, so an app can call it on every launch.
- **Extension.** Use the stock extension (it connects to `com.munim.mtcode.desktop` and `com.munimtech.computer_use.desktop`), or build a variant with its own host names, tab-group title and key: `node scripts/build-extension.mjs --out <dir> --host com.example.desktop --group-title "Example" --key <base64>`. It prints the variant's extension id for `extensionIds`.
- **macOS permissions.** The MCP server is a bare executable, so Accessibility and Screen Recording are granted to the app that spawns it. Only the agent-cursor overlay has a bundle of its own; ship `<agentCursorName>.app` (a copy of the binary plus an `LSUIElement` Info.plist) beside the binary, or it is materialised under `supportDir` on first use.

## Prompting your agent

Look → act → verify. Start an app with `launch_app` and `return_state: true` to get its ids with the launch, or `get_app_state` for an app that is open; act by id with `return_state: true` to see the result in the same call, a whole known flow in one `run_steps`, and `screenshot` when the tree cannot show it. Read pages with `browser_read`, and let the user type passwords through `browser_request_credentials`. Use `zoom` for small text, `hover` for menus that appear on mouse-over, `wait` after loads, keyboard shortcuts for stubborn widgets, `screenshot` with `live: true` and `after` to watch for a change instead of polling, and `point_at` to show the user where something is, with `wait: "read"` before a step you perform or `wait: "click"` for one they do themselves. To explain a screen rather than a task, `annotate` everything worth explaining on it in one call, then scroll and annotate each further screenful. If a call fails with `stopped_by_user`, the user pressed Escape twice: stop and ask. The system-prompt text MT Code gives its agents lives in [`CodexDeveloperInstructions.ts`](https://github.com/munimtechnologies/mtcode/blob/main/apps/server/src/provider/CodexDeveloperInstructions.ts) and is a good starting point.

## Contributing

Leadhand is developed in this repository, a fork of [munim-computer-use](https://github.com/munimtechnologies/munim-computer-use). Issues and pull requests are welcome. A fix that is not about Leadhand's own additions probably belongs in the original project too.

## Credits and license

Leadhand is a fork of [munim-computer-use](https://github.com/munimtechnologies/munim-computer-use), designed and built by [Munim Technologies](https://munimtech.com) (Munim, Inc.) for MT Code; nearly all of the code is theirs. The fork's additions are by devchristian1337, under the same license. On-screen pruning, dialog scoping, notification-based settling, OCR fallback, menu shortcuts and window parking follow [arc-cua](https://github.com/shhivv/arc-cua) (MIT). The agent pointer on Windows and in Chrome tabs is "Bold Cartoon Pixel - Link" by JosiElPro, released under CC0, from [cursors-4u.com](https://www.cursors-4u.com/cursor/bold-cartoon-pixel-link). Copyright 2026 Munim, Inc. Licensed under the Apache License 2.0; see `LICENSE`.

Comparison sources: OpenAI Skydive: [OpenAI's announcement](https://community.openai.com/t/meet-skydive-use-your-computer-at-the-speed-of-thought/1431315) and [TechCrunch](https://techcrunch.com/2026/12/14/openais-skydive-offers-high-speed-voice-controlled-computer-use/) (14 December 2026) · [Codex Computer Use](https://openai.com/index/codex-for-almost-everything/), [its docs](https://developers.openai.com/codex/app/computer-use), [its Windows notes](https://learn.chatgpt.com/docs/computer-use) and [MacStories on how it reads apps](https://www.macstories.net/notes/openais-new-codex-app-has-the-best-computer-use-feature-ive-ever-tested/) · [Cua Driver](https://github.com/trycua/cua) and [its tool reference](https://cua.ai/docs/cua-driver/reference/mcp-tools) · [OpenAI Agents API computer use](https://developers.openai.com/api/docs/guides/agents-api/tools/computer-use) · [Anthropic computer-use demo](https://github.com/anthropics/anthropic-quickstarts/tree/main/computer-use-demo) · [CursorTouch/Windows-MCP](https://github.com/CursorTouch/Windows-MCP) · [CursorTouch/MacOS-MCP](https://github.com/CursorTouch/MacOS-MCP) · [QwenLM/open-computer-use](https://github.com/QwenLM/open-computer-use) · [zavora-ai/computer-use-mcp](https://github.com/zavora-ai/computer-use-mcp) · [mediar-ai/mcp-server-macos-use](https://github.com/mediar-ai/mcp-server-macos-use) · [deploymenttheory/windows-mcp-server](https://github.com/deploymenttheory/windows-mcp-server) · [nuphus-mcp](https://github.com/mrpulor-gh/nuphus-mcp) · [computer-control-mcp](https://github.com/AB498/computer-control-mcp) · [microsoft/playwright-mcp](https://github.com/microsoft/playwright-mcp)
