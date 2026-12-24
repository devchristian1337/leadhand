# leadhand

npm launcher for [Leadhand](https://github.com/devchristian1337/leadhand), an open-source MCP server that lets coding agents use your computer: desktop apps and your signed-in Chrome. On first run it downloads the native binary for your platform from GitHub Releases and starts it over stdio.

```sh
claude mcp add leadhand -- npx -y leadhand
```

macOS (universal), Windows x64 and Linux x64/arm64 (glibc 2.39+, X11) are prebuilt. Elsewhere, build from source and set `COMPUTER_USE_BINARY` to the result. Full documentation: https://github.com/devchristian1337/leadhand

Leadhand is a fork of [munim-computer-use](https://github.com/munimtechnologies/munim-computer-use) by Munim Technologies, under the same Apache-2.0 license.
