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
        .binaryTarget(name: "SendforthFFIBinary", url: "https://github.com/ExaDev/sendforth/releases/download/v0.4.0/Sendforth.xcframework.zip", checksum: "07dbbef55abf0ac5ef98f4f4b28a0c2b9c0ffa6eb88a524b470814e404111aa3"),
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
