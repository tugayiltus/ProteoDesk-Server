# hbbs and hbbr from the source of this repository. The context is the root of the repository, see ../build-images.sh.
FROM rust:1.100-alpine@sha256:1906bb6dd3d6de828a5b0707f06fb35c1f1de4e79c3bceb0193df54e7caa6d32 AS build
RUN apk add --no-cache musl-dev make pkgconf git openssl-dev openssl-libs-static
ENV OPENSSL_STATIC=1
WORKDIR /build
# The build compares the queries with this empty database, whose name is in .env.
COPY Cargo.toml Cargo.lock build.rs .env db_v2.sqlite3 ./
COPY libs libs
COPY src src
RUN cargo build --locked --release -p hbbs --bin hbbs --bin hbbr

FROM alpine:3.23@sha256:469c9ea410b9215eaee7976ba6c0639039b444be8e5d638f7abbada189971eb2 AS server
# Both servers read the key pair of the installation in this folder.
WORKDIR /data
USER 10002:10002

FROM server AS hbbs
COPY --from=build /build/target/release/hbbs /usr/local/bin/
# The key pair is there before the port is open.
HEALTHCHECK --interval=5s --timeout=5s --retries=24 CMD ["nc", "-z", "127.0.0.1", "21116"]
ENTRYPOINT ["hbbs"]

FROM server AS hbbr
COPY --from=build /build/target/release/hbbr /usr/local/bin/
HEALTHCHECK --interval=5s --timeout=5s --retries=24 CMD ["nc", "-z", "127.0.0.1", "21117"]
ENTRYPOINT ["hbbr"]
