/* Browser acceptance tests: drives the real platform UI in Chrome against the
   real Rust backend + PostgreSQL (started by CI). Disposable data only.
   Prints E2E-PASS / E2EFAIL lines; exits non-zero if any screen fails. */
import { chromium } from 'playwright-core';
import fs from 'node:fs';
import { buildIscorePdf, buildImageOnlyPdf } from './iscore-fixture.mjs';

const BASE = process.env.E2E_BASE_URL || 'http://127.0.0.1:8080';
const SHOTS = '/tmp/e2e-shots';
fs.mkdirSync(SHOTS, { recursive: true });

let failures = 0;
async function screen(name, fn) {
  try {
    await fn();
    console.log(`E2E-PASS ${name}`);
  } catch (e) {
    failures++;
    console.log(`E2EFAIL ${name}: ${String(e.message || e).split('\n')[0]}`);
  }
}
function assert(cond, msg) { if (!cond) throw new Error(msg); }

// ------------------------------------------------------------ API seeding
async function apiLogin(email, password) {
  const r = await fetch(BASE + '/api/auth/login', {
    method: 'POST', headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ email, password }),
  });
  if (!r.ok) throw new Error(`seed login failed for ${email}: ${r.status}`);
  const cookie = (r.headers.get('set-cookie') || '').split(';')[0];
  return cookie;
}
// Administrator-issued passwords are flagged must-change server-side.
// Complete the mandatory change (idempotently) so browser logins below use
// the rotated password. Tries initial, then rotated, so re-runs work.
async function rotateIfNeeded(email, initial, rotated) {
  for (const candidate of [initial, rotated]) {
    const r = await fetch(BASE + '/api/auth/login', {
      method: 'POST', headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ email, password: candidate }),
    });
    if (!r.ok) continue;
    const cookie = (r.headers.get('set-cookie') || '').split(';')[0];
    const body = await r.json().catch(() => ({}));
    if (body && body.user && body.user.must_change_password) {
      const ch = await api(cookie, 'POST', '/api/auth/change-password',
        { current_password: candidate, new_password: rotated });
      assert(ch.status === 200, `mandatory change for ${email}: ${ch.status} ${ch.text}`);
      return apiLogin(email, rotated);
    }
    return cookie;
  }
  throw new Error(`seed login failed for ${email}`);
}
async function api(cookie, method, path, body) {
  const r = await fetch(BASE + path, {
    method, headers: { 'Content-Type': 'application/json', Cookie: cookie },
    body: body ? JSON.stringify(body) : undefined,
  });
  const text = await r.text();
  let json = null; try { json = JSON.parse(text); } catch (e) { /* ignore */ }
  return { status: r.status, json, text };
}

const PW_INITIAL = 'e2e-password-123';  // administrator-issued (API/CLI creation)
const PW = 'e2e-password-456';          // after mandatory rotation
const DEPT_INITIAL = 'e2e-dept-pass-123';
const DEPT_PW = 'e2e-dept-pass-456';
const seed = {};
async function seedAll() {
  const deptCookie = await rotateIfNeeded('dept@rm.local', DEPT_INITIAL, DEPT_PW);
  seed.deptCookie = deptCookie;
  const govs = (await api(deptCookie, 'GET', '/api/governorates')).json.governorates;
  assert(govs && govs.length >= 1, 'governorates seeded');
  seed.gov = govs[0];
  const region = await api(deptCookie, 'POST', '/api/regions', { governorate_id: seed.gov.id, name_ar: 'منطقة اختبار المتصفح', name_en: 'E2E Region' });
  assert(region.status === 201, 'create region ' + region.status);
  seed.region = region.json;
  const mkBranch = async (name) => {
    const b = await api(deptCookie, 'POST', '/api/branches', { governorate_id: seed.gov.id, region_id: seed.region.id, name_ar: name, name_en: name, code: null });
    assert(b.status === 201, 'create branch ' + b.status);
    return b.json;
  };
  seed.branchA = await mkBranch('فرع الاختبار أ');
  seed.branchB = await mkBranch('فرع الاختبار ب');
  const mkUser = async (email, role, scope_mode, scopes) => {
    const u = await api(deptCookie, 'POST', '/api/users', {
      email, full_name: email, password: PW_INITIAL, role, scope_mode, phone: '01000000000', employee_code: '', scopes: scopes || [],
    });
    assert(u.status === 201, `create user ${email}: ${u.status} ${u.text}`);
    await rotateIfNeeded(email, PW_INITIAL, PW);
    return u.json;
  };
  seed.officerA = await mkUser('officer-a@rm.local', 'risk_officer', 'scoped', [
    { governorate_id: seed.gov.id, region_id: seed.region.id, branch_id: seed.branchA.id },
  ]);
  seed.officerB = await mkUser('officer-b@rm.local', 'risk_officer', 'scoped', [
    { governorate_id: seed.gov.id, region_id: seed.region.id, branch_id: seed.branchB.id },
  ]);
  seed.senior = await mkUser('senior@rm.local', 'senior_risk_officer', 'scoped', [
    { governorate_id: seed.gov.id, region_id: seed.region.id, branch_id: seed.branchB.id },
  ]);
  seed.leader = await mkUser('leader@rm.local', 'risk_team_leader', 'national');
  seed.scopedMgr = await mkUser('areamgr@rm.local', 'risk_area_manager', 'scoped', [
    { governorate_id: seed.gov.id, region_id: seed.region.id, branch_id: seed.branchA.id },
  ]);
  const mkTicket = async (branch, officer, customer) => {
    const t = await api(deptCookie, 'POST', '/api/tickets', {
      governorate_id: seed.gov.id, region_id: seed.region.id, branch_id: branch.id,
      customer_name: customer, customer_phone: '01011111111', financing_type: 'تمويل نشاط',
      application_amount: '150000', assigned_officer_id: officer.id,
      responsible_manager_id: null, scheduled_visit_date: '2027-01-10', schedule_reason: 'جدولة أولية',
    });
    assert(t.status === 201, 'create ticket ' + t.status + ' ' + t.text);
    return t.json;
  };
  seed.ticketA = await mkTicket(seed.branchA, seed.officerA, 'عميل الاختبار أ');
  seed.ticketB = await mkTicket(seed.branchB, seed.officerA, 'عميل الاختبار ب');
  console.log('seed complete:', seed.ticketA.public_code, seed.ticketB.public_code);
}

// ------------------------------------------------------------ browser helpers
async function loginPage(browser, email, password) {
  const ctx = await browser.newContext();
  const page = await ctx.newPage();
  page.setDefaultTimeout(20000);
  await page.goto(BASE + '/login.html');
  await page.fill('#email', email);
  await page.fill('#password', password);
  await page.click('#loginBtn');
  await page.waitForURL('**/index.html**');
  return { ctx, page };
}
async function bodyText(page) { return page.evaluate(() => document.body.innerText); }
async function shot(page, name) { await page.screenshot({ path: `${SHOTS}/${name}.png`, fullPage: false }).catch(() => {}); }

async function main() {
  await screen('00-seed-api', seedAll);
  if (!seed.ticketA) { console.log('E2EFAIL abort: seeding failed'); process.exit(1); }
  const codeA = seed.ticketA.public_code;
  const codeB = seed.ticketB.public_code;

  let browser;
  try {
    browser = await chromium.launch({ channel: 'chrome', args: ['--no-sandbox', '--disable-dev-shm-usage'] });
  } catch (e) {
    const exe = ['/usr/bin/google-chrome', '/usr/bin/google-chrome-stable', '/usr/bin/chromium', '/usr/bin/chromium-browser']
      .find((p) => fs.existsSync(p));
    if (!exe) throw new Error('no Chrome executable found: ' + e.message);
    browser = await chromium.launch({ executablePath: exe, args: ['--no-sandbox', '--disable-dev-shm-usage'] });
  }

  await screen('01-login-wrong-then-ok', async () => {
    const ctx = await browser.newContext();
    const page = await ctx.newPage();
    page.setDefaultTimeout(20000);
    await page.goto(BASE + '/login.html');
    await page.fill('#email', 'officer-a@rm.local');
    await page.fill('#password', 'totally-wrong-password');
    await page.click('#loginBtn');
    await page.waitForSelector('#loginError .alert-error');
    assert(page.url().includes('/login.html'), 'stays on login after bad password');
    await page.fill('#password', PW);
    await page.click('#loginBtn');
    await page.waitForURL('**/index.html**');
    assert(page.url().includes('/index.html'), 'redirected to dashboard');
    await ctx.close();
  });

  await screen('01b-must-change-password-browser-flow', async () => {
    const email = `mustchange-${Date.now()}@rm.local`;
    const initial = 'initial-pass-123';
    const chosen = 'chosen-pass-456';
    const u = await api(seed.deptCookie, 'POST', '/api/users', {
      email, full_name: 'Must Change E2E', password: initial,
      role: 'risk_officer', scope_mode: 'scoped', phone: '01000000000', employee_code: '', scopes: [],
    });
    assert(u.status === 201, 'create must-change user ' + u.status);
    const ctx = await browser.newContext();
    const page = await ctx.newPage();
    page.setDefaultTimeout(20000);
    await page.goto(BASE + '/login.html');
    await page.fill('#email', email);
    await page.fill('#password', initial);
    await page.click('#loginBtn');
    await page.waitForURL('**/change-password.html**');
    assert(page.url().includes('/change-password.html'), 'forced redirect to change-password page: ' + page.url());
    await page.fill('#currentPassword', initial);
    await page.fill('#newPassword', chosen);
    await page.fill('#confirmPassword', chosen);
    await page.click('#changeBtn');
    await page.waitForURL('**/login.html**');
    const second = await loginPage(browser, email, chosen);
    await second.page.waitForSelector('#ticketsBody');
    await ctx.close();
    await second.ctx.close();
  });

  await screen('02-session-persistence-and-officer-dashboard', async () => {
    const { ctx, page } = await loginPage(browser, 'officer-a@rm.local', PW);
    await page.waitForFunction((c) => document.body.innerText.includes(c), codeA);
    assert((await page.innerText('#headerUserName')).length > 0, 'header user name shown');
    await page.reload();
    await page.waitForFunction((c) => document.body.innerText.includes(c), codeA);
    assert(page.url().includes('/index.html'), 'session persists across reload');
    await shot(page, '02-officer-dashboard');
    await ctx.close();
  });

  await screen('03-manager-dashboard-filter', async () => {
    const { ctx, page } = await loginPage(browser, 'dept@rm.local', DEPT_PW);
    await page.waitForFunction((c) => document.body.innerText.includes(c), codeA);
    await page.fill('#fSearch', codeA);
    await page.click('#applyFilters');
    await page.waitForFunction((c) => document.body.innerText.includes(c), codeA);
    let text = await bodyText(page);
    assert(!text.includes(codeB), 'search filters out other ticket');
    await page.fill('#fSearch', '');
    await page.selectOption('#fStatus', 'closed');
    await page.click('#applyFilters');
    await page.waitForTimeout(800);
    text = await bodyText(page);
    assert(!text.includes(codeA), 'status filter excludes open ticket');
    await page.selectOption('#fStatus', '');
    await page.click('#applyFilters');
    await page.waitForFunction((c) => document.body.innerText.includes(c), codeA);
    await shot(page, '03-manager-dashboard');
    await ctx.close();
  });

  await screen('04-create-ticket-ui', async () => {
    const { ctx, page } = await loginPage(browser, 'dept@rm.local', DEPT_PW);
    await page.click('#navNewTicket');
    await page.waitForURL('**/ticket-new.html**');
    await page.waitForFunction(() => document.getElementById('gov').options.length > 1);
    await page.selectOption('#gov', seed.gov.id);
    await page.waitForFunction(() => document.getElementById('region').options.length > 1);
    await page.selectOption('#region', seed.region.id);
    await page.waitForFunction(() => document.getElementById('branch').options.length > 1);
    await page.selectOption('#branch', seed.branchA.id);
    await page.waitForFunction(() => document.getElementById('officer').options.length > 1);
    await page.selectOption('#officer', seed.officerA.id);
    await page.fill('#customerName', 'عميل من الواجهة');
    await page.fill('#visitDate', '2027-03-01');
    await page.click('#submitBtn');
    await page.waitForURL('**/ticket.html?id=RM-*');
    const urlCode = new URL(page.url()).searchParams.get('id');
    assert(urlCode && urlCode.startsWith('RM-'), 'redirected to ticket detail ' + page.url());
    await page.waitForFunction(() => !document.getElementById('content').classList.contains('hidden'));
    const shown = await page.innerText('#tCode');
    assert(shown === urlCode, 'detail shows created code');
    seed.uiTicketCode = urlCode;
    await shot(page, '04-created-ticket');
    await ctx.close();
  });

  await screen('05-officer-execution-flow', async () => {
    const { ctx, page } = await loginPage(browser, 'officer-a@rm.local', PW);
    await page.goto(`${BASE}/ticket.html?id=${codeA}`);
    await page.waitForFunction(() => !document.getElementById('content').classList.contains('hidden'));
    assert(await page.isDisabled('#avSubmit'), 'availability disabled before admin approval');
    await page.selectOption('#aaStatus', 'approved');
    await page.fill('#aaNote', 'تم خارج المنصة');
    await page.click('#adminApprovalForm button[type=submit]');
    await page.waitForSelector('#actionNotice .alert-ok');
    await page.waitForFunction(() => !document.getElementById('avSubmit').disabled);
    await page.selectOption('#avStatus', 'unavailable');
    await page.click('#availabilityForm button[type=submit]');
    await page.waitForSelector('#actionNotice .alert-ok');
    await page.waitForFunction(() => document.getElementById('tStatus').textContent.includes('موعد جديد'));
    const badge = await page.innerText('#tStatus');
    assert(badge.includes('موعد جديد'), 'awaiting reschedule badge: ' + badge);
    await ctx.close();
  });

  await screen('06-manager-reschedule-ui', async () => {
    const { ctx, page } = await loginPage(browser, 'dept@rm.local', DEPT_PW);
    await page.goto(`${BASE}/ticket.html?id=${codeA}`);
    await page.waitForFunction(() => !document.getElementById('content').classList.contains('hidden'));
    await page.fill('#rsDate', '2027-01-17');
    await page.fill('#rsReason', 'العميل غير متاح في الموعد الأول');
    await page.click('#rescheduleForm button[type=submit]');
    await page.waitForSelector('#actionNotice .alert-ok');
    await page.waitForFunction(() => document.querySelectorAll('#schedulesBody tr').length >= 2);
    await shot(page, '06-rescheduled');
    await ctx.close();
  });

  await screen('07-officer-visit-flow', async () => {
    const { ctx, page } = await loginPage(browser, 'officer-a@rm.local', PW);
    await page.goto(`${BASE}/ticket.html?id=${codeA}`);
    await page.waitForFunction(() => !document.getElementById('content').classList.contains('hidden'));
    await page.selectOption('#avStatus', 'available');
    await page.click('#availabilityForm button[type=submit]');
    await page.waitForFunction(() => document.getElementById('tStatus').textContent.includes('مجدولة'));
    await page.waitForFunction(() => [...document.querySelectorAll('#visitButtons button')].some((b) => b.textContent.includes('التحرك')));
    await page.locator('#visitButtons button', { hasText: 'التحرك' }).click();
    await page.waitForFunction(() => document.getElementById('tStatus').textContent.includes('في الطريق'));
    await page.locator('#visitButtons button', { hasText: 'بدء الزيارة' }).click();
    await page.waitForFunction(() => document.getElementById('tStatus').textContent.includes('الزيارة جارية'));
    await page.locator('#visitButtons button', { hasText: 'إنهاء الزيارة' }).click();
    await page.waitForFunction(() => document.getElementById('tStatus').textContent.includes('اكتملت الزيارة'));
    const badge = await page.innerText('#tStatus');
    assert(badge.includes('اكتملت الزيارة'), 'visit completed badge: ' + badge);
    await shot(page, '07-visit-completed');
    await ctx.close();
  });

  await screen('08-reporting-wizard-open-prefill-draft', async () => {
    const { ctx, page } = await loginPage(browser, 'officer-a@rm.local', PW);
    await page.goto(`${BASE}/ticket.html?id=${codeA}`);
    await page.waitForFunction(() => !document.getElementById('content').classList.contains('hidden'));
    const [reportPage] = await Promise.all([
      ctx.waitForEvent('page'),
      page.click('#openReporting'),
    ]);
    await reportPage.waitForLoadState('load');
    reportPage.setDefaultTimeout(20000);
    const netFails = [];
    reportPage.on('requestfailed', (r) => netFails.push('REQFAIL ' + r.url().split('/').slice(-2).join('/') + ' ' + (r.failure() ? r.failure().errorText : '')));
    reportPage.on('response', (r) => { if (r.status() >= 400) netFails.push('HTTP ' + r.status() + ' ' + r.url().split('/').slice(-2).join('/')); });
    const steps = await reportPage.locator('.step-tab').count();
    assert(steps === 8, 'wizard exposes 8 step tabs, got ' + steps);
    const client = await reportPage.evaluate(() => {
      const el = document.getElementById('clientName');
      return el ? el.value : '';
    });
    assert(client === 'عميل الاختبار أ', 'client prefilled from ticket, got: ' + client);
    // iScore parser + pdf.js lazy-load when the extraction modal opens (original design).
    await reportPage.evaluate(() => window.openExtractModal('client', null));
    // Test-only observation: preload the extraction libs, then wrap the
    // parser entry point so every assertion below runs against the exact
    // analysis object the uploaded-file modal flow itself produces
    // (handleExtractFile resolves window.IscoreParser at call time).
    await reportPage.evaluate(async () => {
      await window.loadExtractionLibs();
      const IP = window.IscoreParser;
      const orig = IP.analyzeText.bind(IP);
      IP.analyzeText = async (...a) => {
        const r = await orig(...a);
        window.__iscoreTestAnalysis = r;
        return r;
      };
    });
    // Feed the SYNTHETIC fixture through the real modal upload path.
    await reportPage.locator('#exFileInput').setInputFiles({
      name: 'synthetic-iscore.pdf', mimeType: 'application/pdf',
      buffer: buildIscorePdf(), // SYNTHETIC fixture: invented data only (see iscore-fixture.mjs)
    });
    try {
      await reportPage.waitForFunction(() => !!window.IscoreParser && typeof window.IscoreParser.analyzeText === 'function', null, { timeout: 10000 });
    } catch (e) {
      const diag = await reportPage.evaluate(() => ({
        hasParser: !!window.IscoreParser,
        hasPdfjs: !!window.pdfjsLib,
        typeofOpen: typeof window.openExtractModal,
        scripts: [...document.querySelectorAll('script[src]')].map((x) => x.getAttribute('src')).filter((x) => x.includes('iscore') || x.includes('pdf')),
        netFails: window.__netFails || [],
      })).catch(() => ({}));
      diag.netFails = netFails;
      throw new Error('parser not loaded after modal open :: ' + JSON.stringify(diag).slice(0, 900));
    }
    const parserOk = await reportPage.evaluate(() => {
      const IP = window.IscoreParser;
      return !!IP && typeof IP.analyzeText === 'function' && typeof IP.parseArabicDate === 'function' &&
        typeof window.buildPlainText === 'function' && typeof window.copyReport === 'function';
    });
    assert(parserOk, 'original IscoreParser + buildPlainText + copyReport present');
    // SYNTHETIC two-page detailed-format fixture: verify the exact extracted
    // values against the analysis captured from the modal's own upload flow,
    // then the modal list, the wizard import mapping, and draft sync.
    await reportPage.waitForSelector('.ex-record-item', { timeout: 15000 });
    const analysis = await reportPage.evaluate(() => window.__iscoreTestAnalysis);
    assert(analysis, 'uploaded-file modal flow produced a captured analysis object');
    const modalUsesCaptured = await reportPage.evaluate(() =>
      window.__iscoreTestAnalysis !== undefined && window.__iscoreTestAnalysis.facilities === exFacilities);
    assert(modalUsesCaptured === true,
      'modal stored the exact facilities array returned by its own analyzeText call (exFacilities)');
    assert(analysis.detection.format === 'detailed' && analysis.detection.recognized === true,
      'fixture detected as detailed format: ' + JSON.stringify(analysis.detection));
    const EXPECTED_CLIENT = {
      name: 'كريم سامي عبد الحميد النجار', nationalId: '29912319999991', score: '612',
      dob: '12 مارس 1990', queryDate: '5 يناير 2026', gender: 'ذكر',
      maritalStatus: 'متزوج', occupation: 'موظف',
    };
    for (const [k, v] of Object.entries(EXPECTED_CLIENT)) {
      assert(analysis.client[k] === v, `client.${k}: expected ${JSON.stringify(v)}, got ${JSON.stringify(analysis.client[k])}`);
    }
    const EXPECTED_FACILITIES = [
      { index: 1, code: 'TESTBNK1', name: 'غير معروف', type: 'قرض شخصي', date: '15 يونيو 2023',
        amount: '250,000', installment: '5,400', lastPayment: '5,400', relationship: 'ضامن شخصي',
        outstandingBalance: '231,500', status: 'ساري', closeDate: null, delayDays: '0',
        overdueAmount: '0', delay: 'منتظم' },
      { index: 2, code: 'TESTBNK2', name: 'غير معروف', type: 'بطاقة ائتمانية', date: '10 أبريل 2022',
        amount: '80,000', installment: '2,000', lastPayment: 'غير متاح', relationship: 'مقترض / حامل البطاقة الأساسية',
        outstandingBalance: 'غير متاح', status: 'مغلق', closeDate: '20 فبراير 2025', delayDays: '20',
        overdueAmount: '1,500', delay: 'متأخر (حتى 30 يوم)' },
    ];
    assert(analysis.facilities.length === 2, 'expected 2 facilities, got ' + analysis.facilities.length);
    EXPECTED_FACILITIES.forEach((exp, i) => {
      for (const [k, v] of Object.entries(exp)) {
        assert(analysis.facilities[i][k] === v,
          `facilities[${i}].${k}: expected ${JSON.stringify(v)}, got ${JSON.stringify(analysis.facilities[i][k])}`);
      }
    });
    const EXPECTED_SUMMARY = {
      totalFacilities: 2, activeFacilities: 1, closedFacilities: 1, otherStatusFacilities: 0,
      institutionsCount: 2, totalCreditAmount: 330000, totalOutstandingBalance: 231500,
      totalInstallments: 7400, delayedFacilitiesCount: 1, totalOverdueAmount: 1500,
      bouncedChecksCount: 2, bouncedChecksAmount: 15000,
    };
    for (const [k, v] of Object.entries(EXPECTED_SUMMARY)) {
      assert(analysis.creditSummary[k] === v, `creditSummary.${k}: expected ${v}, got ${analysis.creditSummary[k]}`);
    }
    assert(analysis.timeline.length === 4, 'expected 4 timeline events, got ' + analysis.timeline.length);
    assert(analysis.timeline.map((e) => e.type).join(',') === 'منح تسهيل,تأخير سداد,منح تسهيل,إغلاق تسهيل',
      'timeline order: ' + analysis.timeline.map((e) => e.type).join(','));
    assert(analysis.timeline[0].date === '2022-04-10' && analysis.timeline[3].date === '2025-02-20',
      'timeline anchors: ' + analysis.timeline.map((e) => e.date).join(','));
    const modalText = await reportPage.locator('#exRecordList').innerText();
    for (const needle of ['قرض شخصي', '250,000', 'ساري', 'بطاقة ائتمانية', '80,000', 'مغلق', 'غير معروف']) {
      assert(modalText.includes(needle), 'extraction modal lists ' + needle);
    }
    await reportPage.click('#exSelectAllOpt');
    await reportPage.click('#exImportBtn');
    await reportPage.waitForFunction(() => !document.getElementById('exModalOverlay').classList.contains('show'));
    const wizardRecords = await reportPage.evaluate(() =>
      clientScoreRecords.map((r) => ({ bank: r.bank, ltype: r.ltype, date: r.date, amount: r.amount, inst: r.inst, delay: r.delay })));
    const EXPECTED_RECORDS = [
      { bank: '', ltype: 'ضامن شخصي', date: '2023-06-15', amount: '250000', inst: '5400', delay: '0' },
      { bank: '', ltype: 'مقترض / حامل البطاقة الأساسية', date: '2022-04-10', amount: '80000', inst: '2000', delay: '20' },
    ];
    assert(JSON.stringify(wizardRecords) === JSON.stringify(EXPECTED_RECORDS),
      'wizard import mapping: ' + JSON.stringify(wizardRecords));
    await reportPage.waitForFunction(async (code) => {
      try {
        const r = await fetch('/api/tickets/' + encodeURIComponent(code) + '/report-draft');
        const j = await r.json();
        const recs = j.draft_data && j.draft_data.clientScoreRecords;
        return Array.isArray(recs) && recs.length === 2 && recs[0].amount === '250000' && recs[1].delay === '20';
      } catch (e) { return false; }
    }, codeA, { timeout: 15000 });
    // central draft sync: edit a field, poll the central draft until the debounced PUT lands.
    // Wizard draft shape: { v, currentStep, fields: { clientName, ... }, ... } (original).
    await reportPage.fill('#clientName', 'عميل الاختبار أ المعدل');
    try {
      await reportPage.waitForFunction(async (code) => {
        try {
          const r = await fetch('/api/tickets/' + encodeURIComponent(code) + '/report-draft');
          const j = await r.json();
          return !!(j.draft_data && j.draft_data.fields && j.draft_data.fields.clientName === 'عميل الاختبار أ المعدل');
        } catch (e) { return false; }
      }, codeA, { timeout: 15000 });
    } catch (e) {
      const draft = await reportPage.evaluate(async (code) => {
        const r = await fetch('/api/tickets/' + encodeURIComponent(code) + '/report-draft');
        return r.json();
      }, codeA);
      throw new Error('central draft not synced :: ' + JSON.stringify(draft && draft.draft_data).slice(0, 300));
    }
    await shot(reportPage, '08-reporting-wizard');
    await reportPage.close();
    await ctx.close();
  });

  await screen('08b-iscore-negatives', async () => {
    const { ctx, page } = await loginPage(browser, 'officer-a@rm.local', PW);
    await page.goto(`${BASE}/ticket.html?id=${codeA}`);
    await page.waitForFunction(() => !document.getElementById('content').classList.contains('hidden'));
    const [reportPage] = await Promise.all([
      ctx.waitForEvent('page'),
      page.click('#openReporting'),
    ]);
    reportPage.setDefaultTimeout(20000);
    await reportPage.waitForFunction(() => typeof window.openExtractModal === 'function', null, { timeout: 15000 });
    // Image-only PDF (no text layer): graceful manual-entry fallback, no OCR.
    await reportPage.evaluate(() => window.openExtractModal('client', null));
    await reportPage.locator('#exFileInput').setInputFiles({
      name: 'synthetic-image-only.pdf', mimeType: 'application/pdf', buffer: buildImageOnlyPdf(),
    });
    await reportPage.waitForFunction(() =>
      document.getElementById('exStatus').textContent.includes('تعذر التعرف على تنسيق الملف'),
      null, { timeout: 15000 });
    assert(await reportPage.locator('.ex-record-item').count() === 0,
      'image-only PDF must not produce records (no OCR)');
    // Truncated/malformed PDF: controlled error message, no crash.
    await reportPage.evaluate(() => window.openExtractModal('client', null));
    await reportPage.locator('#exFileInput').setInputFiles({
      name: 'synthetic-truncated.pdf', mimeType: 'application/pdf',
      buffer: buildIscorePdf().subarray(0, 180),
    });
    await reportPage.waitForFunction(() =>
      document.getElementById('exStatus').textContent.includes('خطأ أثناء المعالجة'),
      null, { timeout: 15000 });
    // Unrecognized text: unknown format, null client fields, empty facilities.
    const unk = await reportPage.evaluate(async () =>
      await window.IscoreParser.analyzeText('نص حر عادي لا يحتوي على أي بيانات ائتمانية 12345', new Map()));
    assert(unk.detection.format === 'unknown' && unk.detection.recognized === false,
      'unrecognized text format: ' + JSON.stringify(unk.detection));
    assert(unk.client.name === null && unk.client.nationalId === null && unk.client.score === null,
      'unrecognized text client fields must be null: ' + JSON.stringify(unk.client));
    assert(Array.isArray(unk.facilities) && unk.facilities.length === 0,
      'unrecognized text must yield zero facilities');
    assert(unk.creditSummary.totalFacilities === 0 && unk.creditSummary.totalCreditAmount === null,
      'unrecognized text summary must be empty/null: ' + JSON.stringify(unk.creditSummary));
    assert(unk.diagnostics.some((d) => d.stage === 'كشف التنسيق'),
      'unrecognized text must carry a format-detection diagnostic');
    await reportPage.close();
    await ctx.close();
  });

  await screen('09-manager-review-and-final-decision', async () => {
    // officer submits a report through the API (wizard generation itself is
    // covered by the jsdom equivalence suite; here we verify the UI review path)
    const offCookie = await apiLogin('officer-a@rm.local', PW);
    const sub = await api(offCookie, 'POST', `/api/tickets/${codeA}/report/submit`, {
      draft_data: { clientName: 'عميل الاختبار أ' }, plain_text: 'تقرير اختبار المتصفح', html_snapshot: '<p>e2e</p>', source: 'generated',
    });
    assert(sub.status === 200, 'officer submit report ' + sub.status);
    const { ctx, page } = await loginPage(browser, 'dept@rm.local', DEPT_PW);
    await page.goto(`${BASE}/ticket.html?id=${codeA}`);
    await page.waitForFunction(() => !document.getElementById('content').classList.contains('hidden'));
    await page.waitForFunction(() => !document.getElementById('reportPanel').classList.contains('hidden'));
    const txt = await page.innerText('#reportText');
    assert(txt === 'تقرير اختبار المتصفح', 'verbatim report text shown to manager');
    await page.fill('#corrComment', 'يرجى تصحيح بند');
    await page.click('#correctionForm button[type=submit]');
    await page.waitForSelector('#actionNotice .alert-ok');
    const sub2 = await api(offCookie, 'POST', `/api/tickets/${codeA}/report/submit`, {
      plain_text: 'تقرير مصحح', html_snapshot: '<p>e2e2</p>', source: 'generated',
    });
    assert(sub2.status === 200 && sub2.json.version === 2, 'resubmission v2: ' + JSON.stringify(sub2.json));
    await page.reload();
    await page.waitForFunction(() => !document.getElementById('content').classList.contains('hidden'));
    await page.waitForFunction(() => !document.getElementById('finalForm').classList.contains('hidden'));
    await page.fill('#fdAmount', '145000');
    await page.fill('#fdDecision', 'موافقة بالمبلغ');
    await page.click('#finalForm button[type=submit]');
    await page.waitForSelector('#actionNotice .alert-ok');
    await page.waitForFunction(() => document.getElementById('tStatus').textContent.includes('مغلقة'));
    await shot(page, '09-closed-ticket');
    await ctx.close();
  });

  await screen('10-role-visibility-browser', async () => {
    // unassigned officer B: dashboard hides codeA; direct URL shows 404 notice only
    const b = await loginPage(browser, 'officer-b@rm.local', PW);
    await b.page.waitForTimeout(1200);
    let text = await bodyText(b.page);
    assert(!text.includes(codeA), 'officer B dashboard hides A ticket');
    await b.page.goto(`${BASE}/ticket.html?id=${codeA}`);
    await b.page.waitForSelector('#apiNotice .alert-error');
    const hiddenContent = await b.page.evaluate(() => document.getElementById('content').classList.contains('hidden'));
    assert(hiddenContent, 'officer B sees no ticket content');
    await b.ctx.close();
    // scoped manager: sees branchA ticket, not branchB ticket
    const s = await loginPage(browser, 'areamgr@rm.local', PW);
    await s.page.waitForFunction((c) => document.body.innerText.includes(c), codeA);
    text = await bodyText(s.page);
    assert(!text.includes(codeB), 'scoped manager dashboard excludes out-of-scope branch ticket');
    await s.ctx.close();
    // senior officer does not see officer A ticket
    const sn = await loginPage(browser, 'senior@rm.local', PW);
    await sn.page.waitForTimeout(1200);
    text = await bodyText(sn.page);
    assert(!text.includes(codeA), 'senior dashboard hides other officer ticket');
    await sn.ctx.close();
  });

  await screen('11-geography-and-users-ui', async () => {
    const { ctx, page } = await loginPage(browser, 'dept@rm.local', DEPT_PW);
    await page.goto(BASE + '/geo.html');
    await page.waitForFunction(() => document.getElementById('govBody').children.length >= 1);
    await page.selectOption('#regionGov', seed.gov.id);
    await page.fill('#regionAr', 'منطقة جديدة من الواجهة');
    await page.click('#regionForm button[type=submit]');
    await page.waitForFunction(() => document.body.innerText.includes('منطقة جديدة من الواجهة'));
    await page.goto(BASE + '/users.html');
    await page.waitForFunction(() => document.querySelectorAll('#usersBody tr').length >= 1);
    await page.fill('#cuEmail', 'ui-created@rm.local');
    await page.fill('#cuName', 'مستخدم الواجهة');
    await page.fill('#cuPassword', PW);
    await page.selectOption('#cuRole', 'risk_team_leader');
    await page.click('#createUserForm button[type=submit]');
    await page.waitForFunction(() => document.body.innerText.includes('ui-created@rm.local'));
    await shot(page, '11-users-ui');
    await ctx.close();
  });

  await screen('12-logout-and-session-revocation', async () => {
    const { ctx, page } = await loginPage(browser, 'officer-a@rm.local', PW);
    await page.click('#logoutBtn');
    await page.waitForURL('**/login.html**');
    await page.goto(BASE + '/index.html');
    await page.waitForURL('**/login.html?next=**');
    await ctx.close();
  });

  await screen('13-mobile-layout', async () => {
    const ctx = await browser.newContext({ viewport: { width: 390, height: 844 } });
    const page = await ctx.newPage();
    page.setDefaultTimeout(20000);
    await page.goto(BASE + '/login.html');
    await page.fill('#email', 'officer-a@rm.local');
    await page.fill('#password', PW);
    await page.click('#loginBtn');
    await page.waitForURL('**/index.html**');
    await page.waitForFunction((c) => document.body.innerText.includes(c), codeA);
    const overflow = await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);
    assert(overflow <= 1, 'no horizontal page overflow at 390px, overflow=' + overflow);
    await shot(page, '13-mobile-dashboard');
    await ctx.close();
  });

  await screen('14-wizard-steps-and-plaintext', async () => {
    const { ctx, page } = await loginPage(browser, 'officer-a@rm.local', PW);
    await page.goto(`${BASE}/ticket.html?id=${codeA}`);
    await page.waitForFunction(() => !document.getElementById('content').classList.contains('hidden'));
    const [reportPage] = await Promise.all([ctx.waitForEvent('page'), page.click('#openReporting')]);
    await reportPage.waitForLoadState('load');
    reportPage.setDefaultTimeout(20000);
    // Step tabs are display-only in the original wizard; traverse with Next,
    // filling each step's required fields (validation mirrors the original).
    const atStep = async (n) => {
      try {
        await reportPage.waitForFunction(
          (k) => document.getElementById('stepCounter') && document.getElementById('stepCounter').textContent.includes('الخطوة ' + k + ' من 8'),
          n, { timeout: 10000 },
        );
      } catch (e) {
        const diag = await reportPage.evaluate(() => ({
          counter: (document.getElementById('stepCounter') || {}).textContent || '',
          step: (typeof currentStep !== 'undefined' ? String(currentStep) : '?'),
          toast: (document.querySelector('.toast') || {}).textContent || '',
          marked: [...document.querySelectorAll('.field-error, .error-input, [style*="border-color: rgb(196, 51, 51)"], [style*="border-color:#C43333"]')].map((el) => el.id || el.tagName).slice(0, 6),
        })).catch(() => ({}));
        throw new Error('wizard stuck before step ' + n + ' :: ' + JSON.stringify(diag).slice(0, 500));
      }
    };
    await reportPage.fill('#activity', 'تجارة تجزئة');
    await reportPage.locator('#clientStatus .radio-btn').first().click();
    await reportPage.fill('#opsEvalVal', 'نشاط قائم منذ سنوات');
    await reportPage.click('#btnNext');
    await atStep(2);
    // Original wizard seeds one guarantor row; step 2 requires its name + relation.
    await reportPage.evaluate(() => {
      document.querySelectorAll('input[id^="gName"]').forEach((el) => {
        if (!el.value) { el.value = 'ضامن الاختبار'; el.dispatchEvent(new Event('input', { bubbles: true })); }
      });
      document.querySelectorAll('input[id^="gRel"]').forEach((el) => {
        if (!el.value) { el.value = 'شريك'; el.dispatchEvent(new Event('input', { bubbles: true })); }
      });
    });
    await reportPage.click('#btnNext');
    await atStep(3);
    await reportPage.click('#btnNext');
    await atStep(4);
    await reportPage.click('#btnNext');
    await atStep(5);
    await reportPage.fill('#obClient', '10000');
    await reportPage.click('#btnNext');
    await atStep(6);
    await reportPage.fill('#investigationResult', 'تم الفحص والاستعلام');
    await reportPage.click('#btnNext');
    await atStep(7);
    await reportPage.fill('#mainActivity', 'محل تجزئة');
    await reportPage.fill('#businessLocation', 'شارع رئيسي — ملك');
    await reportPage.fill('#fieldReport', 'تمت الزيارة والفحص الميداني');
    await reportPage.click('#btnNext');
    await atStep(8);
    const nextLabel = await reportPage.innerText('#btnNext');
    assert(nextLabel.includes('إنشاء التقرير'), 'step 8 next button offers report generation: ' + nextLabel);
    const plain = await reportPage.evaluate(() => window.buildPlainText());
    assert(typeof plain === 'string' && plain.includes('عميل الاختبار أ'), 'buildPlainText generates ticket client text');
    await shot(reportPage, '14-wizard-step8');
    await reportPage.close();
    await ctx.close();
  });

  await screen('15-audit-log-ui', async () => {
    const { ctx, page } = await loginPage(browser, 'dept@rm.local', DEPT_PW);
    await page.goto(BASE + '/audit.html');
    await page.waitForSelector('#auditBody tr');
    await page.waitForFunction(() => document.getElementById('auditBody').innerText.includes('auth_login'));
    await page.fill('#fAction', 'auth_login');
    await page.click('#applyFilters');
    await page.waitForFunction(() => {
      const rows = [...document.querySelectorAll('#auditBody tr')];
      return rows.length >= 1 && rows.every((r) => r.innerText.includes('auth_login'));
    });
    const filtered = await page.evaluate(() => document.getElementById('auditBody').innerText);
    assert(!filtered.includes('auth_logout'), 'audit action filter excludes other actions');
    await shot(page, '15-audit-log');
    await ctx.close();
    // Officers get the role notice and no audit rows in the UI (server enforces 403 too).
    const off = await loginPage(browser, 'officer-a@rm.local', PW);
    await off.page.goto(BASE + '/audit.html');
    await off.page.waitForSelector('#pageNotice .alert-error');
    const offText = await bodyText(off.page);
    assert(!offText.includes('auth_login'), 'officer UI shows no audit rows');
    await off.ctx.close();
  });

  await screen('16-directory-scoping', async () => {
    // Scoped area manager (branch A): directory API returns self + the
    // in-scope officer only — the same source the assignment pickers use.
    const { ctx, page } = await loginPage(browser, 'areamgr@rm.local', PW);
    const data = await page.evaluate(async () => {
      const r = await fetch('/api/users?limit=500');
      const j = await r.json().catch(() => ({}));
      return { status: r.status, emails: (j.users || []).map((u) => u.email) };
    });
    assert(data.status === 200, 'scoped mgr directory status ' + data.status);
    assert(data.emails.includes('areamgr@rm.local'), 'scoped mgr sees self');
    assert(data.emails.includes('officer-a@rm.local'), 'scoped mgr sees in-scope officer');
    assert(!data.emails.includes('officer-b@rm.local'), 'out-of-scope officer hidden');
    assert(!data.emails.includes('leader@rm.local'), 'national user hidden from scoped mgr');
    assert(!data.emails.includes('dept@rm.local'), 'national dept hidden from scoped mgr');
    const detailStatus = await page.evaluate(async (id) => (await fetch('/api/users/' + id)).status, seed.officerB.id);
    assert(detailStatus === 404, 'out-of-scope detail must be 404, got ' + detailStatus);
    await ctx.close();
    // Officers remain blocked from the directory server-side.
    const off = await loginPage(browser, 'officer-a@rm.local', PW);
    const offStatus = await off.page.evaluate(async () => (await fetch('/api/users')).status);
    assert(offStatus === 403, 'officer directory must be 403, got ' + offStatus);
    await off.ctx.close();
  });

  await screen('17-password-change-throttle', async () => {
    const { ctx, page } = await loginPage(browser, 'officer-a@rm.local', PW);
    await page.goto(BASE + '/change-password.html');
    await page.waitForSelector('#whoLine');
    // Default PASSWORD_CHANGE_MAX_FAILURES=5: five wrong-current attempts are
    // rejected 401; the next attempt is throttled 429 even with the correct
    // current password, with an Arabic notice and a disabled submit button.
    for (let i = 0; i < 5; i++) {
      await page.fill('#currentPassword', 'wrong-current-' + i + '-xxxxxxxx');
      await page.fill('#newPassword', 'brand-new-password-123');
      await page.fill('#confirmPassword', 'brand-new-password-123');
      await page.click('#changeBtn');
      await page.waitForSelector('#changeError .alert-error');
      await page.waitForFunction((n) => document.getElementById('changeBtn') && !document.getElementById('changeBtn').disabled, n);
    }
    await page.fill('#currentPassword', PW);
    await page.fill('#newPassword', 'brand-new-password-123');
    await page.fill('#confirmPassword', 'brand-new-password-123');
    await page.click('#changeBtn');
    await page.waitForFunction(() => document.getElementById('changeError').innerText.includes('تم تجاوز عدد محاولات تغيير كلمة المرور'));
    assert(await page.isDisabled('#changeBtn'), 'submit disabled during password-change throttle');
    await shot(page, '17-pwchange-throttle');
    await ctx.close();
    // Recovery: an authorized admin reset clears the throttle; the same
    // (rotated) password then logs in successfully.
    const reset = await api(seed.deptCookie, 'POST', `/api/users/${seed.officerA.id}/password`, { password: PW });
    assert(reset.status === 200, 'admin reset ' + reset.status);
    const relogin = await apiLogin('officer-a@rm.local', PW);
    assert(!!relogin, 'login works after admin reset clears throttle');
  });

  await browser.close();
  console.log(failures === 0 ? 'E2E RESULT: ALL SCREENS PASSED' : `E2E RESULT: ${failures} SCREEN(S) FAILED`);
  process.exit(failures === 0 ? 0 : 1);
}

main().catch((e) => { console.log('E2EFAIL harness-crash: ' + String(e.message || e).split('\n')[0]); process.exit(2); });
