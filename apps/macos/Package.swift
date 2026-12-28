// swift-tools-version: 6.2
import PackageDescription

let package = Package(
    name: "EvAssistant",
    platforms: [.macOS(.v26)],
    dependencies: [.package(path: "../ios/EvKit")],
    targets: [
        .target(name: "LocalHTTP", linkerSettings: [.linkedLibrary("curl")]),
        .target(name: "AssistantKit", dependencies: ["EvKit", "LocalHTTP"]),
        .executableTarget(name: "EvAssistant", dependencies: ["AssistantKit", "EvKit"]),
        .testTarget(name: "AssistantKitTests", dependencies: ["AssistantKit", "EvAssistant"]),
    ],
)
