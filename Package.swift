// swift-tools-version:5.9

import PackageDescription

let package = Package(
    name: "sendforth",
    platforms: [
        .macOS(.v13)
    ],
    products: [
        .library(name: "Sendforth", targets: ["Sendforth"])
    ],
    targets: [
        .binaryTarget(name: "SendforthFFIBinary", url: "https://github.com/ExaDev/sendforth/releases/download/v0.5.1/Sendforth.xcframework.zip", checksum: "b2c800abafdd52af69e8604e030cb2ca87840e6a5ba30f81ccb7cabc3453dbff"),
        .target(name: "SendforthFFI", dependencies: ["SendforthFFIBinary"], path: "FFI", publicHeadersPath: "include"),
        .target(
            name: "Sendforth",
            dependencies: ["SendforthFFI"],
            path: "Sources",
            linkerSettings: [
                .linkedFramework("CoreFoundation"),
                .linkedFramework("Security"),
                .linkedFramework("SystemConfiguration")
            ]
        )
    ]
)
