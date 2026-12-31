// swift-tools-version: 6.2
import Foundation
import PackageDescription

// Xcode and swift run launch a bare executable. Include the privacy
// descriptions there too, before requesting microphone access.
let info = URL(filePath: #filePath).deletingLastPathComponent().appending(path: "Resources/Info.plist")
let voice = Target.Dependency.product(name: "EvVoice", package: "EvKit")
let package = Package(
    name: "EvAssistant",
    platforms: [.macOS(.v26)],
    dependencies: [.package(path: "../apple/EvKit")],
    targets: [
        .target(name: "LocalHTTP", linkerSettings: [.linkedLibrary("curl")]),
        .target(name: "AssistantKit", dependencies: ["EvKit", "LocalHTTP", voice]),
        .executableTarget(
            name: "EvAssistant", dependencies: ["AssistantKit", "EvKit", voice],
            linkerSettings: [.unsafeFlags([
                "-Xlinker", "-sectcreate", "-Xlinker", "__TEXT", "-Xlinker", "__info_plist", "-Xlinker", info.path,
            ])],
        ),
        .testTarget(name: "AssistantKitTests", dependencies: ["AssistantKit", "EvAssistant", voice]),
    ],
)
