#!/usr/bin/env bash
# Post-deploy smoke test for a STAGING deployment (synthetic data only).
# Verifies: health, login page, reporting wizard page, synthetic officer
# login, session identity, and ticket listing. Prints SMOKE-PASS/FAIL.
#
# Env:
#   STAGING_BASE_URL        default http://127.0.0.1:8080
#   STAGING_OFFICER_EMAIL   default officer-staging@rm.local (from seed-staging.py)
#   STAGING_OFFICER_PASSWORD  REQUIRED (the synthetic password you generated
#                             when seeding; never printed, never defaulted)
set -uo pipefail

BASE="${STAGING_BASE_URL:-http://127.0.0.1:8080}"
OFFICER_EMAIL="${STAGING_OFFICER_EMAIL:-officer-staging@rm.local}"
OFFICER_PASSWORD="${STAGING_OFFICER_PASSWORD:-}"
if [ -z "$OFFICER_PASSWORD" ]; then
    echo "error: STAGING_OFFICER_PASSWORD is required (the synthetic password passed to seed-staging.py)" >&2
    exit 2
fi
JAR="$(mktemp)"
trap 'rm -f "$JAR"' EXIT

failures=0
check() { # name, condition-result(0/1)
    if [ "$2" -eq 0 ]; then
        echo "PASS: $1"
    else
        echo "FAIL: $1"
        failures=$((failures + 1))
    fi
}

code_of() { # url [extra curl args...]
    local url="$1"; shift
    curl -s -o /dev/null -w '%{http_code}' "$@" "$url"
}

# 1. Health endpoint reports a reachable database.
body="$(curl -s "$BASE/api/health")"
printf '%s' "$body" | grep -q '"status":"ok"'; check "GET /api/health -> ok ($body)" $?

# 2. Platform login page and vendored reporting wizard are served.
[ "$(code_of "$BASE/login.html")" = "200" ]; check "GET /login.html 200" $?
[ "$(code_of "$BASE/reporting/index.html")" = "200" ]; check "GET /reporting/index.html 200" $?

# 3. Synthetic officer can log in (cookie session issued). Seeded users
#    carry a mandatory password change until first use; seed-staging.py
#    completes it by rotating to a deterministic derivative of the env
#    password (staging-tooling only — must match seed-staging.py). Accept
#    the initial password (rotating below if required) or the rotated one.
ROTATED_PASSWORD="$(printf '%s' "risk-staging-rotate-v1:${OFFICER_PASSWORD}" | sha256sum | cut -c1-40)"
try_login() { # password -> http code; refreshes the cookie jar
    curl -s -o /dev/null -w '%{http_code}' -c "$JAR" \
        -H 'Content-Type: application/json' \
        -d "{\"email\":\"$OFFICER_EMAIL\",\"password\":\"$1\"}" \
        "$BASE/api/auth/login"
}
USED_PASSWORD="$OFFICER_PASSWORD"
login_code="$(try_login "$OFFICER_PASSWORD")"
if [ "$login_code" != "200" ]; then
    USED_PASSWORD="$ROTATED_PASSWORD"
    login_code="$(try_login "$ROTATED_PASSWORD")"
fi
[ "$login_code" = "200" ]; check "POST /api/auth/login (officer) 200" $?

# 4. Session identity resolves to the officer. The cookie is forwarded
#    explicitly: with COOKIE_SECURE=true curl's jar will not send a Secure
#    cookie over plain HTTP, which would silently drop the session here.
SESSION_COOKIE="$(awk '$6 == "risk_session" { print $6 "=" $7 }' "$JAR")"
if [ -z "$SESSION_COOKIE" ]; then
    echo "FAIL: no risk_session cookie issued by login"
    failures=$((failures + 1))
fi
me="$(curl -s -H "Cookie: $SESSION_COOKIE" "$BASE/api/auth/me")"
printf '%s' "$me" | grep -q "$OFFICER_EMAIL"; check "GET /api/auth/me contains officer email" $?

# 4b. Complete the mandatory password change if it is still pending (the
#     seeded flow normally already rotated; direct/manual seeds may not
#     have), then re-login — the change revokes the previous session.
if printf '%s' "$me" | grep -q '"must_change_password":true'; then
    change_code="$(curl -s -o /dev/null -w '%{http_code}' -H "Cookie: $SESSION_COOKIE" \
        -H 'Content-Type: application/json' \
        -d "{\"current_password\":\"$USED_PASSWORD\",\"new_password\":\"$ROTATED_PASSWORD\"}" \
        "$BASE/api/auth/change-password")"
    [ "$change_code" = "200" ]; check "POST /api/auth/change-password (mandatory rotation) 200" $?
    login_code="$(try_login "$ROTATED_PASSWORD")"
    [ "$login_code" = "200" ]; check "POST /api/auth/login (rotated) 200" $?
    SESSION_COOKIE="$(awk '$6 == "risk_session" { print $6 "=" $7 }' "$JAR")"
    me="$(curl -s -H "Cookie: $SESSION_COOKIE" "$BASE/api/auth/me")"
    printf '%s' "$me" | grep -q '"must_change_password":false'; check "must_change_password cleared" $?
fi

# 5. Ticket listing works with the session cookie.
[ "$(code_of "$BASE/api/tickets" -H "Cookie: $SESSION_COOKIE")" = "200" ]; check "GET /api/tickets 200 (session)" $?

if [ "$failures" -eq 0 ]; then
    echo "SMOKE-PASS base=$BASE"
else
    echo "SMOKE-FAIL failures=$failures base=$BASE"
fi
exit "$failures"
