// swift-tools-version: 5.9

import PackageDescription

let package = Package(
    name: "bixat_screen_recorder",
    platforms: [
        .iOS("13.0")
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
                .linkedFramework("ReplayKit"),
                .linkedFramework("AVFoundation"),
            ]
        )
    ]
)
