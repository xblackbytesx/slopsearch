# syntax=docker/dockerfile:1.7
# slopsearch image. Build context is the repo root:
#   docker compose -f docker/docker-compose-build.yml build
#
# Cross-compiles, never emulates: the builder runs on $BUILDPLATFORM and only
# targets $TARGETARCH.

FROM --platform=$BUILDPLATFORM rust:1.100.1-bookworm AS builder
ARG TARGETARCH
WORKDIR /app

RUN set -eux; \
    case "$TARGETARCH" in \
      amd64) triple=x86_64-unknown-linux-gnu; cross="" ;; \
      arm64) triple=aarch64-unknown-linux-gnu; cross="gcc-aarch64-linux-gnu libc6-dev-arm64-cross" ;; \
      *) echo "unsupported TARGETARCH=$TARGETARCH" >&2; exit 1 ;; \
    esac; \
    echo "$triple" > /target-triple; \
    if [ -n "$cross" ]; then apt-get update; apt-get install -y --no-install-recommends $cross; rm -rf /var/lib/apt/lists/*; fi; \
    rustup target add "$triple"

ENV CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc \
    CC_aarch64_unknown_linux_gnu=aarch64-linux-gnu-gcc \
    AR_aarch64_unknown_linux_gnu=aarch64-linux-gnu-ar

# Dependency-cache layer: real manifests, dummy sources. Versions are
# neutralized so a release bump does not invalidate the whole crate graph.
# EVERY workspace member's manifest must be copied here: cargo loads the
# whole workspace first. CI checks this.
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY crates/core/Cargo.toml crates/core/
COPY crates/server/Cargo.toml crates/server/
RUN set -eux; \
    sed -i '/^\[workspace.package\]/,/^\[/ s/^version = .*/version = "0.0.0"/' Cargo.toml; \
    mkdir -p crates/core/src crates/server/src; \
    echo '' > crates/core/src/lib.rs; \
    echo '' > crates/server/src/lib.rs; \
    echo 'fn main(){}' > crates/server/src/main.rs; \
    cargo build --release -p slopsearch-server --target "$(cat /target-triple)"; \
    rm -rf crates/*/src

# Real build. Migrations, templates and static assets are embedded at compile time.
COPY . .
RUN set -eux; \
    triple="$(cat /target-triple)"; \
    touch crates/core/src/lib.rs crates/server/src/lib.rs crates/server/src/main.rs; \
    cargo build --release -p slopsearch-server --target "$triple"; \
    cp "target/$triple/release/slopsearch" /slopsearch

FROM debian:bookworm-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd -g 1000 slopsearch \
    && useradd -u 1000 -g slopsearch -M -s /usr/sbin/nologin slopsearch
COPY --from=builder /slopsearch /usr/local/bin/slopsearch
# No volume: everything the server keeps lives in Postgres.
USER slopsearch
EXPOSE 8080
CMD ["slopsearch", "serve"]
