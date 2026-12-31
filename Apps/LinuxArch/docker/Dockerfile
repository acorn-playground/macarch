# The Linux release build: swift.org's Swift and Rust on Ubuntu 26.04, with what
# LinuxArch builds against (see ../README.md) and what `make deb` needs.
# scripts/release-linux.sh builds this image for each architecture.
FROM swift:6.4.1-resolute

RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
        make dpkg-dev \
        libgtk-4-dev libadwaita-1-dev libsdl3-dev libepoxy-dev \
        libwayland-dev libcurl4-openssl-dev \
        libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev \
        curl ca-certificates \
    && rm -rf /var/lib/apt/lists/*

# Rust, for the core, from rustup (which checks what it downloads).
ENV RUSTUP_HOME=/usr/local/rustup CARGO_HOME=/usr/local/cargo PATH=/usr/local/cargo/bin:$PATH
RUN curl --proto '=https' --tlsv1.2 -fsSL https://sh.rustup.rs \
    | sh -s -- -y --no-modify-path --profile minimal --default-toolchain 1.101.0

# The Swift image has clang but no `cc`, which Rust links with by default.
ENV CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=clang \
    CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER=clang

WORKDIR /src
