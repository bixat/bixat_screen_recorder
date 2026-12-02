// swift-tools-version: 5.9

import PackageDescription

let package = Package(
    name: "bixat_screen_recorder",
    platforms: [
        .macOS("12.3")
    ],
    products: [
        .library(name: "bixat-screen-recorder", targets: ["bixat_screen_recorder"])
    ],
    dependencies: [
        .package(name: "FlutterFramework", path: "../FlutterFramework")
    ],
    targets: [
        .target(
            name: "bixat_screen_recorder",
            dependencies: [
                .product(name: "FlutterFramework", package: "FlutterFramework")
            ],
            linkerSettings: [
                .linkedFramework("ScreenCaptureKit"),
                .linkedFramework("AVFoundation"),
                .linkedFramework("CoreMedia"),
            ]
        )
    ]
)
