# syntax=docker/dockerfile:1
FROM node:24-bookworm-slim AS ui
WORKDIR /ui
COPY apps/harness/web/package*.json ./
RUN npm ci --no-fund --no-audit
COPY apps/harness/web/ ./
RUN npm run build

FROM rust:1-slim-bookworm AS backend
WORKDIR /build
COPY Cargo.toml Cargo.lock ./
COPY apps/harness/Cargo.toml apps/harness/Cargo.toml
COPY apps/codex-provider/Cargo.toml apps/codex-provider/Cargo.toml
COPY apps/claude-code-provider/Cargo.toml apps/claude-code-provider/Cargo.toml
COPY apps/ollama-provider/Cargo.toml apps/ollama-provider/Cargo.toml
# Cargo resolves the whole workspace but only builds haas-harness.
RUN for app in apps/*-provider; do mkdir -p "$app/src" && touch "$app/src/main.rs"; done
COPY apps/harness/src/ apps/harness/src/
COPY providers/file_changes.rs providers/file_changes.rs
RUN --mount=type=cache,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,target=/usr/local/cargo/git,sharing=locked \
    --mount=type=cache,target=/build/target,sharing=locked \
    cargo build --locked --release -p haas-harness && cp target/release/haas-harness /bin/haas-harness

FROM debian:bookworm-slim
ENV PORT=8080 HOSTY_RUNTIME_TYPE=docker HARNESS_WEB_DIR=/opt/harness/web HOSTY_APP_DATA_DIR=/data
RUN mkdir -p /data && chown 10001:10001 /data
COPY --from=ui /ui/dist/ /opt/harness/web/
COPY --from=backend /bin/haas-harness /usr/local/bin/haas-harness
COPY --chmod=755 apps/harness/entrypoint.sh /usr/local/bin/harness-start
EXPOSE 8080
HEALTHCHECK --interval=10s --timeout=5s --retries=3 CMD ["/usr/local/bin/haas-harness", "healthcheck"]
ENTRYPOINT ["/usr/local/bin/harness-start"]
