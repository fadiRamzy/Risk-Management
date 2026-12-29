-- Synthetic DEMO geography for the Railway demo deployment (docs/RAILWAY_DEMO.md).
-- Fictional names only. Fixed UUIDs so scripts/railway-create-demo-users.sh can
-- reference them deterministically. Idempotent: safe to re-run.
-- Run as the restricted runtime role (risk_app has INSERT on these tables).

INSERT INTO governorates (id, name_ar, name_en, code) VALUES
    ('11111111-1111-1111-1111-111111111111', 'محافظة التجربة', 'Demo Governorate', 'DEMO-GOV')
ON CONFLICT (id) DO NOTHING;

INSERT INTO regions (id, governorate_id, name_ar, name_en) VALUES
    ('22222222-2222-2222-2222-222222222222',
     '11111111-1111-1111-1111-111111111111', 'منطقة التجربة', 'Demo Region')
ON CONFLICT (id) DO NOTHING;

INSERT INTO branches (id, governorate_id, region_id, name_ar, name_en, code, is_active) VALUES
    ('33333333-3333-3333-3333-333333333333',
     '11111111-1111-1111-1111-111111111111', '22222222-2222-2222-2222-222222222222',
     'فرع التجربة الرئيسي', 'Demo Main Branch', 'DEMO-BR-01', true),
    ('44444444-4444-4444-4444-444444444444',
     '11111111-1111-1111-1111-111111111111', '22222222-2222-2222-2222-222222222222',
     'فرع التجربة الثاني', 'Demo Second Branch', 'DEMO-BR-02', true)
ON CONFLICT (id) DO NOTHING;
