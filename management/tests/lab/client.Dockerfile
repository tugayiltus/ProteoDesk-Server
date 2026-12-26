# Stock RustDesk client, unmodified, for the disposable ProteoDesk laboratory only.
FROM debian@sha256:8fc23199a66929a35c183c2592c022cd5a99f07fd512fc0e1b9cee4b7329fe2c
ARG CLIENT_SHA256=3d9e5f106b7844a306f6b7041075c47510693b62b3aff3b37d69edb99e5d2520
COPY rustdesk-1.5.5-aarch64.deb /tmp/rustdesk.deb
RUN echo "${CLIENT_SHA256}  /tmp/rustdesk.deb" | sha256sum -c - \
 && apt-get update \
 && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
      /tmp/rustdesk.deb xvfb xauth openbox xterm xdotool imagemagick dbus dbus-x11 \
      libegl1 libgles2 libgl1-mesa-dri libayatana-appindicator3-1 netcat-openbsd procps \
      tesseract-ocr tesseract-ocr-eng \
 && rm -rf /var/lib/apt/lists/* /tmp/rustdesk.deb /etc/machine-id /var/lib/dbus/machine-id
COPY client-entrypoint.sh /usr/local/bin/client-entrypoint
# Root is required by the stock CLI for --password and --option. The container
# has no published ports, no host mounts and an internal network.
ENTRYPOINT ["/usr/local/bin/client-entrypoint"]
