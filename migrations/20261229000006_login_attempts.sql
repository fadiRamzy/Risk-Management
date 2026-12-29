-- Login / password-change throttling counters (PostgreSQL-backed rate limiter).
--
-- One row per throttling subject:
--   subject_type = 'ip'               subject_key = client IP (only when a
--                                     trustworthy IP is available)
--   subject_type = 'account_ip'       subject_key = '<ip>|<lowercase email>'
--   subject_type = 'account'          subject_key = '<lowercase email>'
--                                     (progressive delay only; never a hard lock,
--                                     so merely submitting someone's email cannot
--                                     lock that account)
--   subject_type = 'password_change'  subject_key = '<user uuid>'
--
-- `failures` counts failed attempts inside the fixed window that started at
-- `window_start`; the application treats expired windows as zero and the
-- atomic upsert reopens the window on the next failure. Counters are reset
-- by UPDATE (never DELETE), because the staging hardening revokes DELETE on
-- all tables from the runtime role (risk_app) — SELECT/INSERT/UPDATE arrive
-- via the migrator default privileges. Rows for subjects not seen again are
-- inert (expired windows count as zero).

CREATE TABLE login_attempts (
    subject_type TEXT NOT NULL CHECK (subject_type IN ('ip', 'account_ip', 'account', 'password_change')),
    subject_key  TEXT NOT NULL,
    failures     INTEGER NOT NULL DEFAULT 0 CHECK (failures >= 0),
    window_start TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (subject_type, subject_key)
);

CREATE TRIGGER trg_login_attempts_updated_at
BEFORE UPDATE ON login_attempts
FOR EACH ROW EXECUTE FUNCTION set_updated_at();
