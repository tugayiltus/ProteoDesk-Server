# Build tools for the Rust part of the client on Linux, for the disposable ProteoDesk laboratory only.
# Rust 1.75 and the pkg-config feature are what upstream uses and offers. Codecs come from Debian.
FROM rust@sha256:70c2a016184099262fd7cee46f3d35fec3568c45c62f87e37f7f665f766b1f74
RUN apt-get update \
 && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
      g++ git make nasm clang libclang-dev pkg-config cmake ca-certificates libgtk-3-dev libxcb-randr0-dev libxdo-dev \
      libxfixes-dev libxcb-shape0-dev libxcb-xfixes0-dev libasound2-dev libpulse-dev libssl-dev libpam0g-dev \
      libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev libvpx-dev libaom-dev libyuv-dev libopus-dev \
 && rm -rf /var/lib/apt/lists/*
# Debian ships libyuv without a pkg-config file.
RUN printf 'Name: libyuv\nDescription: YUV conversion\nVersion: 0\nLibs: -lyuv\n' > /usr/share/pkgconfig/libyuv.pc
