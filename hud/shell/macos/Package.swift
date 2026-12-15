// swift-tools-version:5.9
import PackageDescription

let package = Package(
    name: "HUD",
    platforms: [.macOS(.v14)],
    dependencies: [
        .package(url: "https://github.com/apple/swift-atomics.git", from: "1.2.0"),
    ],
    targets: [
        .executableTarget(
            name: "HUD",
            dependencies: [.product(name: "Atomics", package: "swift-atomics")],
            path: "Sources/HUD"),
        .testTarget(name: "HUDTests", dependencies: ["HUD"]),
        // The desktop tools of JT's thinking modes, run by the backend through the `jt-desktop`
        // helper.
        .target(
            name: "JTWingmanComputerUse",
            path: "Sources/JTWingmanComputerUse",
            resources: [.process("Resources")]),
        .target(
            name: "JTDesktop",
            dependencies: ["JTWingmanComputerUse"],
            path: "Sources/JTDesktop"),
        .executableTarget(
            name: "jt-desktop",
            dependencies: ["JTDesktop"],
            path: "Sources/jt-desktop"),
        .testTarget(name: "JTDesktopTests", dependencies: ["JTDesktop"]),
    ]
)
