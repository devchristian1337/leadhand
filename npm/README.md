# leadhand

npm launcher for [Leadhand](https://github.com/devchristian1337/leadhand), an open-source MCP server that lets coding agents use your computer: desktop apps and your signed-in Chrome. On first run it downloads the native binary from GitHub Releases and starts it over stdio.

```sh
claude mcp add leadhand -- npx -y leadhand
```

Windows x64 is prebuilt. On macOS and Linux, [build from source](https://github.com/devchristian1337/leadhand#build-from-source) and set `COMPUTER_USE_BINARY` to the result. Full documentation: https://github.com/devchristian1337/leadhand

Leadhand is a fork of [munim-computer-use](https://github.com/munimtechnologies/munim-computer-use) by Munim Technologies, under the same Apache-2.0 license.
