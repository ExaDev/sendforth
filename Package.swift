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
        .binaryTarget(name: "SendforthFFIBinary", url: "https://github.com/ExaDev/sendforth/releases/download/v0.5.0/Sendforth.xcframework.zip", checksum: "1a6fb3ec2ecc36aa9c9dadecd60d5006c141b24300b37e75c46a6f8d13ddf12c"),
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
