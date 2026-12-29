#!/bin/sh
# Creates the synthetic DEMO users (one per supported role) through the
# binary's secure bootstrap command (`create-user`): Argon2id hashing and
# must_change_password=TRUE, so the first login must set a new password.
# Temporary passwords are generated here at runtime, printed ONCE to the
# deploy log for the operator to capture, and never stored in git.
#
# DEMO ONLY: fictional accounts on reserved @example.invalid addresses.
# Never point this at a database holding real data. Invoked by
# scripts/railway-predeploy.sh when DEMO_SEED=1 (see docs/RAILWAY_DEMO.md);
# idempotent — existing accounts are skipped.
set -eu

# Fixed demo geography UUIDs (must match staging/railway-demo-seed.sql).
GOV_ID="11111111-1111-1111-1111-111111111111"
BRANCH1_ID="33333333-3333-3333-3333-333333333333"
BRANCH2_ID="44444444-4444-4444-4444-444444444444"

gen_pw() {
    # 20 chars from 24 random bytes (well above the 10-char minimum policy).
    head -c 24 /dev/urandom | base64 | tr -d '\n' | tr '+/' '-_' | cut -c1-20
}

create_user() {
    # $1=email $2=full name $3=role $4=scope-mode, remaining args: scope flags
    email="$1"; name="$2"; role="$3"; mode="$4"; shift 4
    pw="$(gen_pw)"
    echo "DEMO-USER email=$email role=$role temp_password=$pw"
    if RISK_BOOTSTRAP_PASSWORD="$pw" /app/risk-management create-user \
        --email "$email" --name "$name" --role "$role" --scope-mode "$mode" "$@"; then
        echo "DEMO-USER $email created (first login must change the password)"
    else
        echo "DEMO-USER $email already exists or failed (skipped)"
    fi
}

create_user "demo.dept@example.invalid"     "Demo Department Manager" risk_department_manager national
create_user "demo.area@example.invalid"     "Demo Area Manager"       risk_area_manager       scoped --governorate-id "$GOV_ID" --branch-id "$BRANCH1_ID"
create_user "demo.supervisor@example.invalid" "Demo Supervisor"       risk_supervisor         scoped --governorate-id "$GOV_ID" --branch-id "$BRANCH1_ID"
create_user "demo.leader@example.invalid"   "Demo Team Leader"        risk_team_leader        scoped --governorate-id "$GOV_ID" --branch-id "$BRANCH1_ID"
create_user "demo.senior@example.invalid"   "Demo Senior Officer"     senior_risk_officer     scoped --governorate-id "$GOV_ID" --branch-id "$BRANCH1_ID"
create_user "demo.officer@example.invalid"  "Demo Risk Officer"       risk_officer            scoped --governorate-id "$GOV_ID" --branch-id "$BRANCH1_ID"
create_user "demo.officer2@example.invalid" "Demo Second Officer"     risk_officer            scoped --governorate-id "$GOV_ID" --branch-id "$BRANCH2_ID"

echo "DEMO-USER done: log in once per account to complete the forced password change,"
echo "DEMO-USER then record the final passwords in a password manager."
