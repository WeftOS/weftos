// swift-tools-version: 6.0
// WeftAppleShim: generic, iOS-portable Swift shim over Apple's on-device models.
// No third-party dependencies. On-device only; the only socket is loopback.
import PackageDescription

let package = Package(
    name: "WeftAppleShim",
    platforms: [.macOS("26.0"), .iOS("26.0")],
    products: [
        .library(name: "WeftAppleCore", targets: ["WeftAppleCore"]),
        .library(name: "WeftAppleServer", targets: ["WeftAppleServer"]),
        .executable(name: "weft-apple-shim", targets: ["weft-apple-shim"]),
    ],
    targets: [
        // Pure capability core: no AppKit, no sockets. Safe to link into an iOS app.
        .target(name: "WeftAppleCore"),
        // Loopback OpenAI-compatible HTTP surface over the core (Network.framework).
        .target(name: "WeftAppleServer", dependencies: ["WeftAppleCore"]),
        // CLI host. macOS only; iOS apps embed WeftAppleServer directly.
        .executableTarget(name: "weft-apple-shim", dependencies: ["WeftAppleServer", "WeftAppleCore"]),
        .testTarget(name: "WeftAppleCoreTests", dependencies: ["WeftAppleCore", "WeftAppleServer"]),
    ],
    swiftLanguageModes: [.v5]
)
