# Stock RustDesk client, unmodified, for the disposable ProteoDesk laboratory only.
FROM debian@sha256:8fc23199a66929a35c183c2592c022cd5a99f07fd512fc0e1b9cee4b7329fe2c
# lab.sh names the package for the processor of the computer.
ARG PACKAGE
ARG CLIENT_SHA256
COPY ${PACKAGE} /tmp/rustdesk.deb
RUN echo "${CLIENT_SHA256}  /tmp/rustdesk.deb" | sha256sum -c - \
 && apt-get update \
 && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
      /tmp/rustdesk.deb ca-certificates xvfb xauth openbox xterm xdotool imagemagick dbus dbus-x11 \
      iproute2 libegl1 libgles2 libgl1-mesa-dri libayatana-appindicator3-1 netcat-openbsd procps \
      tesseract-ocr tesseract-ocr-eng \
 && rm -rf /var/lib/apt/lists/* /tmp/rustdesk.deb /etc/machine-id /var/lib/dbus/machine-id
COPY client-entrypoint.sh /usr/local/bin/client-entrypoint
# lab-client runs the client of this machine. /etc/lab-client names its program, and client-built.Dockerfile puts another one there.
RUN echo rustdesk > /etc/lab-client \
 && printf '#!/bin/sh\nexec "$(cat /etc/lab-client)" "$@"\n' > /usr/local/bin/lab-client && chmod 755 /usr/local/bin/lab-client
# Root is required by the stock CLI for --password and --option. The container
# has no published ports, no host mounts and an internal network.
ENTRYPOINT ["/usr/local/bin/client-entrypoint"]
