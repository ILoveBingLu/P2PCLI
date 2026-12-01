# syntax=docker/dockerfile:1
FROM rust:1-bookworm AS builder
WORKDIR /src

COPY Cargo.toml Cargo.lock ./
COPY vendor ./vendor
COPY crates/core ./crates/core
COPY crates/server ./crates/server
COPY crates/cli/Cargo.toml ./crates/cli/Cargo.toml
COPY crates/dev/Cargo.toml ./crates/dev/Cargo.toml
COPY crates/screen/Cargo.toml ./crates/screen/Cargo.toml
COPY crates/mobile-ffi/Cargo.toml ./crates/mobile-ffi/Cargo.toml
COPY crates/harmony-ffi/Cargo.toml ./crates/harmony-ffi/Cargo.toml
COPY app/src-tauri/Cargo.toml ./app/src-tauri/Cargo.toml

# 仅构建 p2pcli-server（保留工作空间依赖锁定的版本与特征）
RUN mkdir -p crates/cli/src crates/dev/src crates/screen/src crates/mobile-ffi/src crates/harmony-ffi/src app/src-tauri/src \
 && touch crates/cli/src/main.rs crates/dev/src/main.rs crates/screen/src/lib.rs crates/mobile-ffi/src/lib.rs crates/harmony-ffi/src/lib.rs app/src-tauri/src/lib.rs \
 && cargo build --release --locked -p p2pcli-server

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/*
COPY --from=builder /src/target/release/p2pcli-server /usr/local/bin/p2pcli-server

VOLUME ["/data"]
EXPOSE 7788/udp 8443/tcp 7842/udp 80/tcp 443/tcp
ENTRYPOINT ["/usr/local/bin/p2pcli-server"]
CMD ["--data-dir", "/data", "--with-relay"]
