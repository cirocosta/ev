// swift-tools-version: 6.2
import PackageDescription

let voice = Target.Dependency.product(name: "EvVoice", package: "EvKit")
let package = Package(
    name: "EvAssistant",
    platforms: [.macOS(.v26)],
    dependencies: [.package(path: "../ios/EvKit")],
    targets: [
        .target(name: "LocalHTTP", linkerSettings: [.linkedLibrary("curl")]),
        .target(name: "AssistantKit", dependencies: ["EvKit", "LocalHTTP", voice]),
        .executableTarget(name: "EvAssistant", dependencies: ["AssistantKit", "EvKit", voice]),
        .testTarget(name: "AssistantKitTests", dependencies: ["AssistantKit", "EvAssistant", voice]),
    ],
)
