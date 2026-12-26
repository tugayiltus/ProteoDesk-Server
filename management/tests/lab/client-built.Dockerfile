# The stock laboratory client with the Rust program built by build-client.sh in front of it. The stock files stay, because
# the built program has no window of its own.
FROM proteodesk-lab-client:1.5.5
RUN apt-get update \
 && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
      libyuv0 libaom3 libvpx7 libopus0 libgstreamer-plugins-base1.0-0 ca-certificates \
 && rm -rf /var/lib/apt/lists/*
# proteodesk, or rustdesk for the previous client. lab.sh names it.
ARG PROGRAM
COPY ${PROGRAM} /usr/local/bin/${PROGRAM}
RUN chmod 755 "/usr/local/bin/$PROGRAM" && ! ldd "/usr/local/bin/$PROGRAM" | grep 'not found' \
 && echo "/usr/local/bin/$PROGRAM" > /etc/lab-client
# The program accepts input only while a connection window runs, so the stock one is kept running.
# It listens in the folder of RustDesk. ProteoDesk looks in its own one and finds the links there.
RUN mkdir -m 700 /tmp/ProteoDesk-0 && ln -s /tmp/RustDesk-0/ipc_cm /tmp/RustDesk-0/ipc_pa /tmp/ProteoDesk-0/
ENTRYPOINT ["bash", "-c", "export DISPLAY=:1; while :; do /usr/share/rustdesk/rustdesk --cm >/tmp/cm.log 2>&1 || true; sleep 1; done & exec /usr/local/bin/client-entrypoint"]
