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
        .binaryTarget(name: "SendforthFFIBinary", url: "https://github.com/ExaDev/sendforth/releases/download/v0.5.2/Sendforth.xcframework.zip", checksum: "c19040d5155c92b82743cd4a27b3f7e38c872019146050f2651dc0275577939a"),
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
