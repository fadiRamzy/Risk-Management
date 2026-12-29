-- Risk Management System — initial schema (PostgreSQL 16+)
-- Single central database for all governorates / regions / branches / users.
-- Never seed real customer data, passwords, or production secrets here.

CREATE EXTENSION IF NOT EXISTS pgcrypto;

-- ------------------------------------------------------------ updated_at helper
CREATE OR REPLACE FUNCTION set_updated_at() RETURNS TRIGGER AS $$
BEGIN
    NEW.updated_at = now();
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

-- ---------------------------------------------------------------- geography
CREATE TABLE governorates (
    id         UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    name_ar    TEXT NOT NULL,
    name_en    TEXT NOT NULL,
    code       TEXT NOT NULL UNIQUE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE regions (
    id             UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    governorate_id UUID NOT NULL REFERENCES governorates(id) ON DELETE RESTRICT,
    name_ar        TEXT NOT NULL,
    name_en        TEXT NOT NULL DEFAULT '',
    created_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (governorate_id, name_ar)
);
CREATE INDEX idx_regions_governorate ON regions (governorate_id);

CREATE TABLE branches (
    id             UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    governorate_id UUID NOT NULL REFERENCES governorates(id) ON DELETE RESTRICT,
    region_id      UUID REFERENCES regions(id) ON DELETE SET NULL,
    name_ar        TEXT NOT NULL,
    name_en        TEXT NOT NULL DEFAULT '',
    code           TEXT,
    is_active      BOOLEAN NOT NULL DEFAULT TRUE,
    created_at     TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX idx_branches_governorate ON branches (governorate_id);
CREATE INDEX idx_branches_region ON branches (region_id);

CREATE OR REPLACE FUNCTION branches_region_consistency() RETURNS TRIGGER AS $$
DECLARE
    region_gov UUID;
BEGIN
    IF NEW.region_id IS NOT NULL THEN
        SELECT governorate_id INTO region_gov FROM regions WHERE id = NEW.region_id;
        IF region_gov IS NULL OR region_gov <> NEW.governorate_id THEN
            RAISE EXCEPTION 'branch region does not belong to its governorate';
        END IF;
    END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER trg_branches_region_consistency
BEFORE INSERT OR UPDATE ON branches
FOR EACH ROW EXECUTE FUNCTION branches_region_consistency();

-- ---------------------------------------------------------------- users
-- Roles: risk_officer / senior_risk_officer hold identical officer permissions.
-- risk_team_leader / risk_supervisor / risk_area_manager / risk_department_manager
-- hold identical management permissions (user-account administration is restricted
-- to risk_department_manager in the API layer).
CREATE TABLE users (
    id            UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    email         TEXT NOT NULL,
    full_name     TEXT NOT NULL,
    password_hash TEXT NOT NULL,
    role          TEXT NOT NULL CHECK (role IN (
        'risk_officer', 'senior_risk_officer',
        'risk_team_leader', 'risk_supervisor',
        'risk_area_manager', 'risk_department_manager'
    )),
    -- Management geographic visibility: 'national' = all, 'scoped' = user_scopes rows.
    -- Ignored for officers (they only ever see their own assigned tickets).
    scope_mode    TEXT NOT NULL DEFAULT 'scoped' CHECK (scope_mode IN ('national', 'scoped')),
    phone         TEXT NOT NULL DEFAULT '',
    employee_code TEXT NOT NULL DEFAULT '',
    is_active     BOOLEAN NOT NULL DEFAULT TRUE,
    token_version INTEGER NOT NULL DEFAULT 0,
    created_by    UUID REFERENCES users(id) ON DELETE SET NULL,
    created_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at    TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE UNIQUE INDEX uq_users_email_lower ON users (lower(email));
CREATE INDEX idx_users_role ON users (role);
CREATE INDEX idx_users_active ON users (is_active);

CREATE TRIGGER trg_users_updated_at
BEFORE UPDATE ON users
FOR EACH ROW EXECUTE FUNCTION set_updated_at();

-- Management geographic scopes. NULL region/branch act as downward wildcards:
-- (gov, NULL, NULL) = whole governorate; (gov, region, NULL) = region; full triple = branch.
CREATE TABLE user_scopes (
    id             UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    user_id        UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    governorate_id UUID NOT NULL REFERENCES governorates(id) ON DELETE RESTRICT,
    region_id      UUID REFERENCES regions(id) ON DELETE CASCADE,
    branch_id      UUID REFERENCES branches(id) ON DELETE CASCADE,
    created_at     TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE UNIQUE INDEX uq_user_scopes_nulls_not_distinct
    ON user_scopes (user_id, governorate_id, region_id, branch_id) NULLS NOT DISTINCT;
CREATE INDEX idx_user_scopes_user ON user_scopes (user_id);

CREATE OR REPLACE FUNCTION user_scope_consistency() RETURNS TRIGGER AS $$
DECLARE
    region_gov UUID;
    branch_gov UUID;
    branch_region UUID;
BEGIN
    IF NEW.region_id IS NOT NULL THEN
        SELECT governorate_id INTO region_gov FROM regions WHERE id = NEW.region_id;
        IF region_gov IS NULL OR region_gov <> NEW.governorate_id THEN
            RAISE EXCEPTION 'scope region does not belong to its governorate';
        END IF;
    END IF;
    IF NEW.branch_id IS NOT NULL THEN
        SELECT governorate_id, region_id INTO branch_gov, branch_region
        FROM branches WHERE id = NEW.branch_id;
        IF branch_gov IS NULL OR branch_gov <> NEW.governorate_id THEN
            RAISE EXCEPTION 'scope branch does not belong to its governorate';
        END IF;
        IF NEW.region_id IS NOT NULL AND branch_region IS NOT NULL AND branch_region <> NEW.region_id THEN
            RAISE EXCEPTION 'scope branch does not belong to its region';
        END IF;
    END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER trg_user_scopes_consistency
BEFORE INSERT OR UPDATE ON user_scopes
FOR EACH ROW EXECUTE FUNCTION user_scope_consistency();

-- ---------------------------------------------------------------- tickets
CREATE SEQUENCE ticket_code_seq START WITH 1;

CREATE TABLE tickets (
    id                      UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    public_code             TEXT NOT NULL UNIQUE,  -- e.g. RM-2026-000123
    governorate_id          UUID NOT NULL REFERENCES governorates(id) ON DELETE RESTRICT,
    region_id               UUID REFERENCES regions(id) ON DELETE SET NULL,
    branch_id               UUID NOT NULL REFERENCES branches(id) ON DELETE RESTRICT,
    customer_name           TEXT NOT NULL,
    customer_phone          TEXT NOT NULL DEFAULT '',
    guarantor_details       JSONB NOT NULL DEFAULT '{}'::jsonb,
    financing_type          TEXT NOT NULL DEFAULT '',
    application_no          TEXT NOT NULL DEFAULT '',
    application_amount      NUMERIC(15, 2),
    finance_purpose         TEXT NOT NULL DEFAULT '',
    assigned_officer_id     UUID NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    responsible_manager_id  UUID NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    created_by              UUID NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    status                  TEXT NOT NULL DEFAULT 'new' CHECK (status IN (
        'new', 'scheduled', 'awaiting_reschedule',
        'en_route', 'visit_in_progress', 'visit_completed',
        'report_submitted', 'correction_requested',
        'closed', 'cancelled'
    )),
    -- Recorded manually by the officer after the external (off-platform) approval.
    admin_approval_status       TEXT NOT NULL DEFAULT 'not_recorded'
        CHECK (admin_approval_status IN ('not_recorded', 'approved', 'rejected')),
    admin_approval_note         TEXT NOT NULL DEFAULT '',
    admin_approval_recorded_by  UUID REFERENCES users(id) ON DELETE SET NULL,
    admin_approval_recorded_at  TIMESTAMPTZ,
    -- Recorded manually by the officer after customer contact (no email integration).
    availability_status         TEXT NOT NULL DEFAULT 'unknown'
        CHECK (availability_status IN ('unknown', 'available', 'unavailable')),
    availability_note           TEXT NOT NULL DEFAULT '',
    availability_recorded_by    UUID REFERENCES users(id) ON DELETE SET NULL,
    availability_recorded_at    TIMESTAMPTZ,
    scheduled_visit_date        DATE,
    movement_started_at         TIMESTAMPTZ,
    visit_started_at            TIMESTAMPTZ,
    visit_completed_at          TIMESTAMPTZ,
    credit_report_comment       TEXT NOT NULL DEFAULT '',
    review_comment              TEXT NOT NULL DEFAULT '',
    correction_comment          TEXT NOT NULL DEFAULT '',
    final_evaluation_amount     NUMERIC(15, 2),
    final_decision              TEXT NOT NULL DEFAULT '',
    final_decision_by           UUID REFERENCES users(id) ON DELETE SET NULL,
    final_decision_at           TIMESTAMPTZ,
    created_at              TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at              TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX idx_tickets_officer ON tickets (assigned_officer_id, status);
CREATE INDEX idx_tickets_branch ON tickets (branch_id);
CREATE INDEX idx_tickets_manager ON tickets (responsible_manager_id);
CREATE INDEX idx_tickets_status_date ON tickets (status, scheduled_visit_date);
CREATE INDEX idx_tickets_customer_search ON tickets (lower(customer_name));
CREATE INDEX idx_tickets_created ON tickets (created_at DESC);

CREATE TRIGGER trg_tickets_updated_at
BEFORE UPDATE ON tickets
FOR EACH ROW EXECUTE FUNCTION set_updated_at();

-- Every scheduled date is kept; postponement inserts a new row, never deletes history.
CREATE TABLE ticket_schedules (
    id             UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    ticket_id      UUID NOT NULL REFERENCES tickets(id) ON DELETE CASCADE,
    scheduled_date DATE NOT NULL,
    reason         TEXT NOT NULL DEFAULT '',
    set_by         UUID NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    created_at     TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX idx_ticket_schedules_ticket ON ticket_schedules (ticket_id, created_at);

-- Append-only chronological log per ticket.
CREATE TABLE ticket_activities (
    id         UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    ticket_id  UUID NOT NULL REFERENCES tickets(id) ON DELETE CASCADE,
    actor_id   UUID NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    action     TEXT NOT NULL,
    details    JSONB NOT NULL DEFAULT '{}'::jsonb,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX idx_ticket_activities_ticket ON ticket_activities (ticket_id, created_at);

-- ---------------------------------------------------------------- reports
-- Version 0 / status 'draft' is the autosaved wizard draft. Submissions append new
-- versions; previous submissions become 'superseded' (plain_text / html_snapshot are
-- stored exactly as the vendored cash engine produced them).
CREATE TABLE reports (
    id            UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    ticket_id     UUID NOT NULL REFERENCES tickets(id) ON DELETE CASCADE,
    version       INTEGER NOT NULL,
    status        TEXT NOT NULL CHECK (status IN ('draft', 'submitted', 'superseded')),
    draft_data    JSONB,
    plain_text    TEXT NOT NULL DEFAULT '',
    html_snapshot TEXT NOT NULL DEFAULT '',
    submitted_by  UUID REFERENCES users(id) ON DELETE SET NULL,
    submitted_at  TIMESTAMPTZ,
    created_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (ticket_id, version)
);
CREATE INDEX idx_reports_ticket_version ON reports (ticket_id, version DESC);

CREATE TRIGGER trg_reports_updated_at
BEFORE UPDATE ON reports
FOR EACH ROW EXECUTE FUNCTION set_updated_at();

-- ---------------------------------------------------------------- audit log
CREATE TABLE audit_logs (
    id          UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    user_id     UUID REFERENCES users(id) ON DELETE SET NULL,
    action      TEXT NOT NULL,
    entity_type TEXT NOT NULL DEFAULT '',
    entity_id   TEXT NOT NULL DEFAULT '',
    details     JSONB NOT NULL DEFAULT '{}'::jsonb,
    ip_address  TEXT NOT NULL DEFAULT '',
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX idx_audit_entity ON audit_logs (entity_type, entity_id, created_at DESC);
CREATE INDEX idx_audit_user ON audit_logs (user_id, created_at DESC);
CREATE INDEX idx_audit_created ON audit_logs (created_at DESC);
