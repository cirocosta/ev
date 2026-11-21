// swift-tools-version: 6.0
import PackageDescription

let package = Package(
    name: "EvKit",
    platforms: [.iOS(.v18), .macOS(.v15)],
    products: [
        .library(name: "EvKit", targets: ["EvKit"]),
    ],
    targets: [
        .target(name: "EvKit"),
        .testTarget(
            name: "EvKitTests",
            dependencies: ["EvKit"],
        ),
    ],
)
