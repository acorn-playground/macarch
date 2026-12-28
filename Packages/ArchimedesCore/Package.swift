// swift-tools-version: 6.2
import PackageDescription

let package = Package(
    name: "ArchimedesCore",
    platforms: [.macOS(.v26)],
    products: [
        .library(name: "ArchimedesCore", targets: ["ArchimedesCore"]),
        .library(name: "ArchimedesEmbedding", targets: ["ArchimedesEmbedding"]),
    ],
    targets: [
        // The core itself, which is Rust: scripts/build-core.sh builds it.
        .systemLibrary(name: "CArc"),
        // The core as Swift has it.
        .target(
            name: "ArchimedesCore",
            dependencies: ["CArc"],
            linkerSettings: [.unsafeFlags(["-L\(Context.packageDirectory)/../../build/lib"])]
        ),
        // Host-neutral machine facade: everything a host needs, in bytes
        // and integers (no paths, clocks or threads). The WebAssembly module
        // (wasm/) is the same one.
        .target(
            name: "ArchimedesEmbedding",
            dependencies: ["ArchimedesCore"]
        ),
        .testTarget(
            name: "ArchimedesEmbeddingTests",
            dependencies: ["ArchimedesEmbedding"]
        ),
        .testTarget(
            name: "ArchimedesCoreTests",
            dependencies: ["ArchimedesCore"],
            resources: [.copy("Resources")]
        ),
    ],
    swiftLanguageModes: [.v5]
)
