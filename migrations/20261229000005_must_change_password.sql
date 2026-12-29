-- Mandatory password change for administrator-issued passwords.
--
-- Users created or reset by an administrator (API create-user, admin
-- password reset, and the `create-user` CLI bootstrap) are flagged
-- must_change_password = TRUE. The AuthUser extractor rejects every
-- protected route for such sessions with 403 password_change_required,
-- except the allowlist needed to complete the change itself
-- (/api/auth/me, /api/auth/logout, /api/auth/change-password).
-- A successful self-service change clears the flag and bumps
-- token_version (revoking all existing sessions).
--
-- Existing rows default to FALSE: credentials that predate this migration
-- were not issued as one-time initial passwords by this mechanism, so
-- nobody is locked out by the upgrade itself.

ALTER TABLE users
    ADD COLUMN must_change_password BOOLEAN NOT NULL DEFAULT FALSE;
