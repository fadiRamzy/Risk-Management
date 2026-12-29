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
# postgresql-client-15 is for the Railway pre-deploy step (psql hardening /
# demo seeding — see scripts/railway-predeploy.sh); inert under Compose.
FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates postgresql-client-15 \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --system app \
    && useradd --system --gid app --no-create-home app
WORKDIR /app
COPY --from=builder /app/target/release/risk-management /app/risk-management
COPY frontend /app/frontend
COPY --chmod=0755 scripts/railway-predeploy.sh scripts/railway-start.sh scripts/railway-create-demo-users.sh /app/scripts/
COPY staging/db-hardening.sql staging/railway-demo-seed.sql /app/staging/
USER app
ENV FRONTEND_DIR=/app/frontend \
    BIND_ADDR=0.0.0.0:8080
EXPOSE 8080
# Liveness probe: HTTP GET /api/health, passes only on a 200 (the app
# returns 503 when its database is unreachable), so a dead-database app
# is reported unhealthy instead of merely accepting TCP connections.
HEALTHCHECK --interval=30s --timeout=5s --start-period=15s --retries=3 \
    CMD bash -c 'exec 3<>/dev/tcp/127.0.0.1/8080 && printf "GET /api/health HTTP/1.0\r\nHost: 127.0.0.1\r\n\r\n" >&3 && head -n 1 <&3 | grep -q " 200 "'
CMD ["/app/risk-management"]
