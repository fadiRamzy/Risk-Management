#!/usr/bin/env bash
# Runs once when the codespace is created (postCreateCommand).
#
# Generates the codespace-local synthetic credentials file
# (.devcontainer/codespace.env, mode 600, gitignored) if it does not exist
# yet, and warms the Cargo dependency cache. Values are NEVER printed.
# Start the actual stack afterwards with ./.devcontainer/start-staging.sh.
set -euo pipefail

cd "$(dirname "$0")/.."

ENV_FILE=".devcontainer/codespace.env"
if [ ! -f "$ENV_FILE" ]; then
    umask 077
    {
        echo "# Synthetic codespace-only credentials. Generated locally, never commit."
        echo "POSTGRES_PASSWORD=$(openssl rand -hex 32)"
        echo "POSTGRES_APP_PASSWORD=$(openssl rand -hex 32)"
        echo "JWT_SECRET=$(openssl rand -hex 64)"
        echo "STAGING_ADMIN_EMAIL=dept-staging@rm.local"
        echo "STAGING_ADMIN_PASSWORD=$(openssl rand -hex 16)"
        echo "STAGING_OFFICER_EMAIL=officer-staging@rm.local"
        echo "STAGING_OFFICER_PASSWORD=$(openssl rand -hex 16)"
        echo "STAGING_MANAGER_EMAIL=areamgr-staging@rm.local"
        echo "STAGING_MANAGER_PASSWORD=$(openssl rand -hex 16)"
    } > "$ENV_FILE"
    chmod 600 "$ENV_FILE"
    echo "codespace: generated synthetic credentials in $ENV_FILE (gitignored, mode 600)"
else
    echo "codespace: $ENV_FILE already exists; keeping it"
fi

# Warm the Rust dependency cache so the first `cargo build` / Docker build
# is faster. Non-fatal: the start script builds the app image regardless.
cargo fetch --locked || cargo fetch || \
    echo "codespace: cargo fetch failed (offline?); will retry at build time"

cat <<'EOF'

Codespace ready. To start the temporary private staging stack, run:

    ./.devcontainer/start-staging.sh

It brings up PostgreSQL 16 + the app via the existing
docker-compose.staging.yml, seeds synthetic data, and runs the smoke test.
Then open the Ports tab (port 8080, visibility PRIVATE) in your browser.
Stop the codespace when finished to save your free quota — see
.devcontainer/README.md.
EOF
