// swift-tools-version:6.1
import PackageDescription

// Desktop control MCP server. macOS only: it talks to the Accessibility API,
// which has no counterpart on other platforms, so the build is gated on darwin
// by the desktop artifact script rather than by a runtime check here.
let package = Package(
  name: "leadhand",
  // macOS 14 for SCScreenshotManager, which replaces the deprecated
  // CGWindowListCreateImage path for window capture.
  platforms: [.macOS(.v14)],
  targets: [
    // Private CoreGraphics API for the invisible display that background
    // control parks minimized and hidden windows on. Objective-C, so ARC
    // handles the private classes' init family.
    .target(
      name: "VirtualDisplay",
      path: "VirtualDisplay",
    ),
    .executableTarget(
      name: "leadhand",
      dependencies: ["VirtualDisplay"],
      path: "Sources",
    ),
    // `swift test`. The tests import the executable itself, which never runs
    // there: main.swift's top-level code, its globals included, is not
    // executed, so they call only functions that read none of those globals.
    .testTarget(
      name: "leadhandTests",
      dependencies: ["leadhand"],
      path: "Tests",
    ),
  ],
  // Swift 6 language mode would turn this server's main-thread hops and
  // shared registries into strict-concurrency errors; the code is written for
  // and tested in Swift 5 mode, which the 6.x toolchains keep supporting.
  swiftLanguageModes: [.v5],
)
