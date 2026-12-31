// swift-tools-version: 6.0
import PackageDescription

let package = Package(
    name: "EvKit",
    platforms: [.iOS(.v18), .macOS(.v15)],
    products: [
        .library(name: "EvKit", targets: ["EvKit"]),
        .library(name: "EvVoice", targets: ["EvVoice"]),
    ],
    targets: [
        .target(name: "EvKit"),
        .target(name: "EvVoice", dependencies: ["EvKit"]),
        .testTarget(
            name: "EvKitTests",
            dependencies: ["EvKit"]
        ),
    ]
)
