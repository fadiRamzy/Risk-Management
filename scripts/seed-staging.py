#!/usr/bin/env python3
"""Seed SYNTHETIC staging data via the public API (stdlib only).

Creates (or reuses) one region + two branches under an existing
(migration-seeded) governorate, one risk officer, one branch-scoped area
manager, and two synthetic tickets assigned to the officer. Genuinely
idempotent: re-running finds existing region/branches/users/tickets by
name/email/customer and reuses them instead of creating duplicates.

Hard guard: refuses to run unless STAGING_SYNTHETIC=1 is set in the
environment, so it cannot be pointed at a real deployment by accident.
Never use with real customer/employee data.

Passwords are NEVER defaulted and NEVER printed. Generate strong synthetic
passwords on the host (e.g. `openssl rand -hex 16`) and pass them via env.

Administrator-issued passwords are flagged must-change server-side (the
platform rejects every protected route until the change is completed).
This script completes the mandatory change for the admin and the seeded
users by rotating each initial synthetic password to a deterministic
derivative (sha256 of a fixed staging-only tag plus the initial password,
truncated) — the same derivation scripts/smoke-staging.sh applies — which
keeps seed/smoke idempotent across re-runs. Real users instead choose
their own new password in the change-password UI (reuse is rejected).

Required env:
  STAGING_ADMIN_EMAIL, STAGING_ADMIN_PASSWORD       department manager (bootstrap)
  STAGING_OFFICER_PASSWORD, STAGING_MANAGER_PASSWORD  passwords for seeded users
Optional env:
  STAGING_BASE_URL        default http://127.0.0.1:8080
  STAGING_OFFICER_EMAIL   default officer-staging@rm.local
  STAGING_MANAGER_EMAIL   default areamgr-staging@rm.local
"""

import hashlib
import json
import os
import sys
import urllib.error
import urllib.request

BASE = os.environ.get("STAGING_BASE_URL", "http://127.0.0.1:8080").rstrip("/")
ADMIN_EMAIL = os.environ.get("STAGING_ADMIN_EMAIL", "")
ADMIN_PASSWORD = os.environ.get("STAGING_ADMIN_PASSWORD", "")
OFFICER_EMAIL = os.environ.get("STAGING_OFFICER_EMAIL", "officer-staging@rm.local")
OFFICER_PASSWORD = os.environ.get("STAGING_OFFICER_PASSWORD", "")
MANAGER_EMAIL = os.environ.get("STAGING_MANAGER_EMAIL", "areamgr-staging@rm.local")
MANAGER_PASSWORD = os.environ.get("STAGING_MANAGER_PASSWORD", "")

REGION_NAME = "منطقة تجريبية STAGING"
BRANCH_A_NAME = "فرع تجريبي أ STAGING"
BRANCH_B_NAME = "فرع تجريبي ب STAGING"


def fail(message):
    print(f"seed-staging: ERROR: {message}", file=sys.stderr)
    sys.exit(1)


class Client:
    """Minimal API client. The session cookie is forwarded manually (from the
    login response's Set-Cookie header) instead of via a cookie jar: with
    COOKIE_SECURE=true the cookie is `Secure`, and cookie jars refuse to send
    it back over plain HTTP, which would break seeding against a local or
    tunnelled staging URL. Manual forwarding works over both HTTP and HTTPS.
    """

    def __init__(self):
        self.opener = urllib.request.build_opener()
        self.session_cookie = None

    def call(self, method, path, body=None):
        data = json.dumps(body).encode() if body is not None else None
        headers = {"Content-Type": "application/json"}
        if self.session_cookie:
            headers["Cookie"] = self.session_cookie
        req = urllib.request.Request(
            BASE + path,
            data=data,
            method=method,
            headers=headers,
        )
        try:
            with self.opener.open(req, timeout=30) as resp:
                if path.startswith("/api/auth/login"):
                    set_cookie = resp.headers.get("Set-Cookie", "")
                    if set_cookie:
                        self.session_cookie = set_cookie.split(";")[0].strip()
                return resp.status, json.loads(resp.read().decode() or "{}")
        except urllib.error.HTTPError as e:
            raw = e.read().decode(errors="replace")
            try:
                parsed = json.loads(raw)
            except ValueError:
                parsed = {"raw": raw}
            return e.code, parsed


def rotated_password(initial):
    """Deterministic synthetic-staging rotation (must match smoke-staging.sh)."""
    return hashlib.sha256(f"risk-staging-rotate-v1:{initial}".encode()).hexdigest()[:40]


def unlocked_client(email, initial_password, label):
    """Log in and, if a mandatory password change is pending, complete it.

    Tries the initial (administrator-issued) password first, then the
    rotated derivative, so re-runs against an already-rotated account work.
    Returns a Client holding a fully unlocked session. Never prints values.
    """
    rotated = rotated_password(initial_password)
    for candidate in (initial_password, rotated):
        client = Client()
        status, data = client.call(
            "POST", "/api/auth/login", {"email": email, "password": candidate}
        )
        if status != 200:
            continue
        user = data.get("user") or {}
        if user.get("must_change_password"):
            status, data = client.call(
                "POST", "/api/auth/change-password",
                {"current_password": candidate, "new_password": rotated},
            )
            if status != 200:
                fail(f"{label} mandatory password change failed: HTTP {status}: {data}")
            client = Client()
            status, data = client.call(
                "POST", "/api/auth/login", {"email": email, "password": rotated}
            )
            if status != 200:
                fail(f"{label} login after mandatory change failed: HTTP {status}")
        return client
    fail(f"{label} login failed for {email} (check the synthetic passwords)")


def find_or_create(client, list_path, list_key, match, create_path, payload):
    status, data = client.call("GET", list_path)
    if status != 200:
        fail(f"GET {list_path} -> {status}: {data}")
    for item in data.get(list_key, []):
        if match(item):
            return item, False
    status, data = client.call("POST", create_path, payload)
    if status != 201:
        fail(f"POST {create_path} -> {status}: {data}")
    return data, True


def find_or_create_ticket(client, branch, region_id, officer, customer_name):
    """Idempotent ticket creation: reuse an existing identical synthetic ticket."""
    path = (
        f"/api/tickets?branch_id={branch['id']}"
        f"&assigned_officer_id={officer['id']}&limit=100"
    )
    status, data = client.call("GET", path)
    if status != 200:
        fail(f"GET {path} -> {status}: {data}")
    for ticket in data.get("tickets", []):
        if ticket.get("customer_name") == customer_name:
            return ticket, False
    status, data = client.call("POST", "/api/tickets", {
        "governorate_id": branch["governorate_id"],
        "region_id": region_id,
        "branch_id": branch["id"],
        "customer_name": customer_name,
        "customer_phone": "01011111111",
        "financing_type": "تمويل نشاط",
        "application_amount": "150000",
        "assigned_officer_id": officer["id"],
        "responsible_manager_id": None,
        "scheduled_visit_date": "2027-01-10",
        "schedule_reason": "جدولة تجريبية STAGING",
    })
    if status != 201:
        fail(f"create ticket {customer_name} -> HTTP {status}: {data}")
    return data, True


def main():
    if os.environ.get("STAGING_SYNTHETIC") != "1":
        fail("refusing to run: set STAGING_SYNTHETIC=1 to confirm synthetic staging data")
    if not ADMIN_EMAIL or not ADMIN_PASSWORD:
        fail("STAGING_ADMIN_EMAIL and STAGING_ADMIN_PASSWORD are required")
    if not OFFICER_PASSWORD:
        fail(
            "STAGING_OFFICER_PASSWORD is required (generate one on the host, "
            "e.g. openssl rand -hex 16; it is never printed)"
        )
    if not MANAGER_PASSWORD:
        fail(
            "STAGING_MANAGER_PASSWORD is required (generate one on the host, "
            "e.g. openssl rand -hex 16; it is never printed)"
        )

    client = unlocked_client(ADMIN_EMAIL, ADMIN_PASSWORD, "admin")

    status, data = client.call("GET", "/api/governorates")
    governorates = data.get("governorates", [])
    if status != 200 or not governorates:
        fail(f"no governorates available (migration seed missing?): HTTP {status}")
    gov = governorates[0]
    print(f"governorate: {gov.get('name_ar')} ({gov['id']})")

    region, made = find_or_create(
        client, "/api/regions", "regions",
        lambda r: r.get("governorate_id") == gov["id"] and r.get("name_ar") == REGION_NAME,
        "/api/regions",
        {"governorate_id": gov["id"], "name_ar": REGION_NAME, "name_en": "Staging Region"},
    )
    print(f"region {'created' if made else 'exists'}: {region['id']}")

    branches = {}
    for key, name in (("A", BRANCH_A_NAME), ("B", BRANCH_B_NAME)):
        branch, made = find_or_create(
            client, "/api/branches", "branches",
            lambda b, n=name: b.get("governorate_id") == gov["id"] and b.get("name_ar") == n,
            "/api/branches",
            {"governorate_id": gov["id"], "region_id": region["id"],
             "name_ar": name, "name_en": name, "code": None},
        )
        branches[key] = branch
        print(f"branch {key} {'created' if made else 'exists'}: {branch['id']}")

    def mk_user(email, password, role, scope_mode, scopes):
        _, existing = client.call("GET", "/api/users")
        found = None
        for u in existing.get("users", []):
            if u.get("email") == email:
                found = u
                break
        if found is None:
            status, data = client.call("POST", "/api/users", {
                "email": email, "full_name": email, "password": password,
                "role": role, "scope_mode": scope_mode,
                "phone": "01000000000", "employee_code": "", "scopes": scopes,
            })
            if status != 201:
                fail(f"create user {email} -> HTTP {status}: {data}")
            found, made = data, True
        else:
            made = False
        # Complete the mandatory first-login change (idempotent: an
        # already-rotated account logs in with the rotated password).
        unlocked_client(email, password, "seeded user")
        return found, made

    officer, made = mk_user(OFFICER_EMAIL, OFFICER_PASSWORD, "risk_officer", "scoped", [])
    print(f"officer {'created' if made else 'exists'}: {OFFICER_EMAIL}")
    manager, made = mk_user(
        MANAGER_EMAIL, MANAGER_PASSWORD, "risk_area_manager", "scoped",
        [{"governorate_id": gov["id"], "region_id": region["id"], "branch_id": branches["A"]["id"]}],
    )
    print(f"area manager {'created' if made else 'exists'}: {MANAGER_EMAIL}")

    for label, branch, customer in (
        ("A", branches["A"], "عميل تجريبي أ STAGING"),
        ("B", branches["B"], "عميل تجريبي ب STAGING"),
    ):
        ticket, made = find_or_create_ticket(client, branch, region["id"], officer, customer)
        state = "created" if made else "exists (reused)"
        print(f"ticket {label} {state}: {ticket.get('public_code')}")

    print("seed-staging: OK (synthetic data only)")
    print(f"seeded logins (mandatory change completed with the synthetic rotation): {OFFICER_EMAIL}, {MANAGER_EMAIL}")


if __name__ == "__main__":
    main()
