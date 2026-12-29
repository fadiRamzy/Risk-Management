# syntax=docker/dockerfile:1
# Build stage (sqlx migrations are embedded at compile time).
# Cargo.lock is copied and the build runs --locked so image builds are
# reproducible and use exactly the committed dependency versions.
FROM rust:1-slim AS builder
WORKDIR /app
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY migrations ./migrations
RUN cargo build --release --locked

# Runtime stage: minimal Debian + CA certificates, unprivileged user.
FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --system app \
    && useradd --system --gid app --no-create-home app
WORKDIR /app
COPY --from=builder /app/target/release/risk-management /app/risk-management
COPY frontend /app/frontend
USER app
ENV FRONTEND_DIR=/app/frontend \
    BIND_ADDR=0.0.0.0:8080
EXPOSE 8080
# Liveness probe (TCP connect; the app also exposes GET /api/health).
HEALTHCHECK --interval=30s --timeout=3s --start-period=15s --retries=3 \
    CMD timeout 2 bash -c '</dev/tcp/127.0.0.1/8080 >/dev/null 2>&1' || exit 1
CMD ["/app/risk-management"]
