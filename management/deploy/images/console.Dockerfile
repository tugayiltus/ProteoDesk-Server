# The console as static files behind the proxy. The context is management, see ../build-images.sh.
FROM node:26-alpine@sha256:5f34ae846dc28d3666d2929d94301a3cf79ca946c36f467525ee869dfb171e33 AS build
ENV NEXT_TELEMETRY_DISABLED=1
WORKDIR /build
COPY web/package.json web/package-lock.json ./
RUN npm ci
COPY web .
RUN npm run build

FROM caddy:2-alpine@sha256:003a97808e781aa9f7e75cc2f43d34d461099031faf5e20faefb9f61126836f0
COPY deploy/images/Caddyfile /etc/caddy/Caddyfile
COPY web/Caddyfile /etc/caddy/console.Caddyfile
COPY --from=build /build/out /srv
# The program of the base image may open ports below 1024, and with that right it does not start in a container that
# must not get new rights. A copy does not have it, and the proxy listens on port 8443.
RUN cp /usr/bin/caddy /tmp/caddy && mv /tmp/caddy /usr/bin/caddy
ENV XDG_CONFIG_HOME=/tmp XDG_DATA_HOME=/tmp
USER 10003:10003
HEALTHCHECK --interval=5s --timeout=5s --retries=24 CMD ["nc", "-z", "127.0.0.1", "8443"]
