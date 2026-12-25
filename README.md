# Leadhand

Give your coding agent control of desktop apps and Chrome, or ask it to **show you where to click**. Leadhand is an [MCP](https://modelcontextprotocol.io) server for Windows, macOS and Linux. It reads controls by name through the accessibility tree, so your model can work without vision.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="./.github/resources/guide-dark.svg">
  <img src="./.github/resources/guide-light.svg" width="100%" alt="Illustrated example. Asked to show seat C03, Leadhand finds button e11, points to it and waits for your click.">
</picture>

[Quick start](#quick-start) · [Benchmarks](#benchmarks) · [Guide](docs/guide.md) · [Releases](https://github.com/devchristian1337/leadhand/releases)

## Quick start

On **Windows x64**, install [Node.js](https://nodejs.org) 18 or later. Choose your client below. The [npm package](https://www.npmjs.com/package/leadhand) downloads the binary on first use.

```sh
# Claude Code
claude mcp add leadhand -- npx -y leadhand
```

```sh
# Codex
codex mcp add leadhand -- npx -y leadhand
```

<details>
<summary>Cursor and other MCP clients</summary>

Add this entry to `.cursor/mcp.json` or your client's MCP configuration.

```json
{
  "mcpServers": {
    "leadhand": { "command": "npx", "args": ["-y", "leadhand"] }
  }
}
```

</details>

For browser tools, [connect the Chrome extension](docs/guide.md#chrome-extension-optional).

### Build from source

On **macOS 14+** and **Linux**, [build the server and set permissions](docs/guide.md#macos-and-linux-build-it). Register the binary's absolute path in place of `npx -y leadhand`.

## Try it

> Open Calculator and show me how to work out 15% of 80. Wait for me to click each button.

On Windows and macOS, `point_at` can wait for your click. To let the agent do the work, ask it to enter the calculation and read back the result. [Background input varies by platform](docs/guide.md#works-alongside-you).

Press **Esc twice** to stop actions. Use [app and site rules](docs/guide.md#apps-and-sites-the-agent-may-use) to limit access.

## Benchmarks

Leadhand 0.21.0 read the 12-seat grid in **19.1 ms** and the 96-seat grid in **134.2 ms**. We tested all three MCP servers on the same Windows 11 desktop and checked every seat label in every response.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="./.github/resources/benchmark-dark.svg">
  <img src="./.github/resources/benchmark-light.svg" width="100%" alt="Median read times for 12 and 96 buttons. Leadhand 19.1 and 134.2 ms, Zavora 26.3 and 174.8 ms, Cua Driver 32.5 and 246.2 ms.">
</picture>

Each bar shows the median of 24 text-only calls after warm-up. These timings exclude startup, screenshots, clicks and model inference.

[Method and results](docs/benchmarks.md) · [Raw samples](docs/bench-read.json) · [Run the benchmark](docs/benchmarks.md#reproduce-the-test)

## Documentation

[Tool reference](docs/guide.md#tools-61) · [Voice assistant](docs/guide.md#voice-assistant) · [Environment flags](docs/guide.md#environment-flags) · [Embedding](docs/guide.md#embedding-in-an-app) · [Tests](docs/guide.md#tests) · [Report an issue](https://github.com/devchristian1337/leadhand/issues)

## Credits and license

Leadhand is a fork of [munim-computer-use](https://github.com/munimtechnologies/munim-computer-use) by [Munim Technologies](https://munimtech.com). Contributions by devchristian1337 include guided tasks, the Windows pointer and faster app launches.

Copyright 2026 Munim, Inc. · [Apache 2.0](LICENSE) · [Acknowledgements](docs/guide.md#acknowledgements)
