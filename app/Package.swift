// swift-tools-version:5.9
// App de HomeSync. Se compila con `scripts/build-app.sh`, que la empaqueta
// como HomeSync.app junto con el servicio `homesyncd`.
import PackageDescription

let package = Package(
    name: "HomeSync",
    platforms: [.macOS(.v14)],
    products: [
        .executable(name: "HomeSync", targets: ["HomeSync"])
    ],
    targets: [
        .target(name: "HomeSyncKit"),
        .executableTarget(name: "HomeSync", dependencies: ["HomeSyncKit"]),
        // Pruebas: `swift run -c release HomeSyncKitCheck` (ver Sources/HomeSyncKitCheck).
        .executableTarget(name: "HomeSyncKitCheck", dependencies: ["HomeSyncKit"])
    ]
)
