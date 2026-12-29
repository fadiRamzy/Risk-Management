#!/bin/sh
# Railway start command for the Risk-Management app service.
# Railway provides $PORT and routes public traffic to it; this binary binds
# $BIND_ADDR, so translate. Migration/secret variables are dropped from the
# app process environment (the app only needs DATABASE_URL=risk_app).
set -eu

export BIND_ADDR="0.0.0.0:${PORT:-8080}"
unset MIGRATOR_DATABASE_URL DEMO_SEED
exec /app/risk-management
