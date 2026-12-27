# The management service. The context is management/api, see ../build-images.sh.
FROM rust:1.100-slim-trixie@sha256:ad7ede69a91f2774ba938f9beeb7971568f056854f269b7be7b27cfb4d72062e AS build
WORKDIR /build
COPY Cargo.toml Cargo.lock build.rs ./
COPY migrations migrations
COPY src src
RUN cargo build --locked --release --bin proteodesk-management

FROM debian:trixie-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979
# Mail servers and sign-in providers are checked against the authorities that the system trusts.
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/*
COPY --from=build /build/target/release/proteodesk-management /usr/local/bin/
USER 10001:10001
HEALTHCHECK --interval=5s --timeout=5s --retries=24 CMD ["bash", "-c", "exec 3<>/dev/tcp/127.0.0.1/21114 && printf 'GET /admin/v1/health HTTP/1.0\\r\\n\\r\\n' >&3 && grep -q '\"ok\"' <&3"]
ENTRYPOINT ["proteodesk-management"]
CMD ["serve"]
