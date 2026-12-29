# 多阶段构建：Rust 编译阶段
FROM rust:1-slim-bookworm AS builder
WORKDIR /src

# 先拷贝清单以缓存依赖层
COPY Cargo.toml Cargo.lock ./
COPY crates/muse-core/Cargo.toml crates/muse-core/
COPY crates/muse-store/Cargo.toml crates/muse-store/
COPY crates/muse-notify/Cargo.toml crates/muse-notify/
COPY crates/muse-hub/Cargo.toml crates/muse-hub/
COPY crates/muse-cli/Cargo.toml crates/muse-cli/

COPY crates ./crates
COPY docs ./docs
RUN cargo build --release --bin muse-hub --bin muse-cli

# 运行时精简镜像（含 CA 证书用于 HTTPS 出站通知）
FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && useradd -r -u 10001 -m -d /data muse

COPY --from=builder /src/target/release/muse-hub /usr/local/bin/muse-hub
COPY --from=builder /src/target/release/muse-cli /usr/local/bin/muse-cli
RUN mkdir -p /usr/local/share/muse-hub/downloads \
    && cp /usr/local/bin/muse-cli /usr/local/share/muse-hub/downloads/muse-cli \
    && cp /usr/local/bin/muse-cli "/usr/local/share/muse-hub/downloads/muse-cli-linux-$(uname -m)"

USER muse
WORKDIR /data
ENV HOST=0.0.0.0 \
    PORT=9529 \
    DB_PATH=/data/coordinator.db \
    PUBLIC_HUB_URL=https://hub.example.com \
    CLI_DOWNLOAD_DIR=/usr/local/share/muse-hub/downloads

EXPOSE 9529
ENTRYPOINT ["/usr/local/bin/muse-hub"]
