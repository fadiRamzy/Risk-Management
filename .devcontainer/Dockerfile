# Codespace development container for Risk-Management.
# Based on the official Rust devcontainer image; adds the PostgreSQL 16
# client (matching the staging server major version, as required by
# scripts/backup.sh / scripts/restore-check.sh) and python3 for the
# stdlib-only seed script. Docker itself comes from the docker-in-docker
# feature in devcontainer.json, so the EXISTING docker-compose.staging.yml
# stack runs unmodified inside the codespace.
FROM mcr.microsoft.com/devcontainers/rust:1-bookworm

RUN install -d /usr/share/postgresql-common/pgdg \
    && curl -fsSL https://www.postgresql.org/media/keys/ACCC4CF8.asc \
        -o /usr/share/postgresql-common/pgdg/apt.postgresql.org.asc \
    && echo "deb [signed-by=/usr/share/postgresql-common/pgdg/apt.postgresql.org.asc] https://apt.postgresql.org/pub/repos/apt bookworm-pgdg main" \
        > /etc/apt/sources.list.d/pgdg.list \
    && apt-get update \
    && apt-get install -y --no-install-recommends postgresql-client-16 python3 \
    && rm -rf /var/lib/apt/lists/*
