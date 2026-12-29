/* risk-bridge.js — Risk-Management integration bridge for the vendored `cash`
   reporting module. This file is NEW (not part of cash) and must never change
   reporting calculations, formulas, or outputs.
   Responsibilities (integration only):
     1. Require the unified platform session (cookie) — replaces cash's
        username-only access gate. Server-side authorization remains authoritative.
     2. When opened as /reporting/?ticket=<public-code-or-uuid>, load the ticket's
        central draft into the wizard's original local draft slot, mirror draft
        saves to the server, and submit generated reports (plain text + HTML
        snapshot exactly as produced by the original engine) to the ticket.
     3. Pre-fill branch/client/officer/visit-date from the ticket into EMPTY fields.
   If the platform API is unreachable (e.g. static preview without backend), the
   bridge shows a dismissible preview notice and lets the original standalone
   behaviour run. A 401 from a reachable API always redirects to login. */
(function () {
  'use strict';

  var DRAFT_KEY = 'fieldVisitReportDraft_v1'; // original wizard key — do not change
  var params = new URLSearchParams(location.search);
  var ticketParam = params.get('ticket');

  var state = {
    ready: false,        // /api/auth/me succeeded
    unreachable: false,  // API could not be reached at all
    ticket: null,        // ticket summary when ?ticket= present
    saveTimer: null,
  };

  function apiFetch(path, opts) {
    opts = opts || {};
    opts.credentials = 'same-origin';
    opts.headers = Object.assign({ 'Accept': 'application/json' }, opts.headers || {});
    // Bound every bridge request so a stalled API can never hang the wizard init.
    if (typeof AbortController !== 'undefined' && !opts.signal) {
      var controller = new AbortController();
      opts.signal = controller.signal;
      setTimeout(function () { try { controller.abort(); } catch (e) {} }, 10000);
    }
    return fetch(path, opts);
  }

  function showGateOverlay(message, allowPreviewDismiss) {
    if (document.getElementById('riskGate')) return;
    var css = document.createElement('style');
    css.textContent =
      '#riskGate{position:fixed;inset:0;z-index:2147483647;display:flex;align-items:center;justify-content:center;padding:20px;background:rgba(247,248,250,.97);color:#20293A;direction:rtl;font-family:"Times New Roman",Times,serif}' +
      '#riskGate .rg{background:#fff;border:1px solid rgba(28,42,58,.12);border-radius:20px;padding:28px 24px;max-width:400px;width:100%;text-align:center;box-shadow:0 10px 28px rgba(28,42,58,.12)}' +
      '#riskGate h1{font-size:17px;margin-bottom:6px}#riskGate p{font-size:13px;color:#67728A;line-height:1.7}' +
      '#riskGate button{margin-top:16px;width:100%;height:44px;border:0;border-radius:12px;background:#1C5EA8;color:#fff;font:700 14px "Times New Roman",Times,serif;cursor:pointer}' +
      '#riskGate button.ghost{background:#fff;color:#1C5EA8;border:1.5px solid rgba(28,94,168,.4)}';
    var box = document.createElement('div');
    box.id = 'riskGate';
    box.setAttribute('role', 'dialog');
    box.setAttribute('aria-modal', 'true');
    box.innerHTML =
      '<div class="rg"><h1>منصة إدارة المخاطر</h1><p></p>' +
      (allowPreviewDismiss ? '<button type="button" class="ghost" id="riskGatePreview">المتابعة في وضع المعاينة المحلي</button>' : '') +
      '</div>';
    box.querySelector('p').textContent = message;
    function mount() { document.head.appendChild(css); document.body.appendChild(box); }
    if (document.body) mount(); else document.addEventListener('DOMContentLoaded', mount);
    var btn = box.querySelector('#riskGatePreview');
    if (btn) btn.addEventListener('click', function () { box.remove(); css.remove(); });
  }

  function redirectToLogin() {
    var next = encodeURIComponent(location.pathname + location.search);
    location.href = '/login.html?next=' + next;
  }

  // Kick off session check immediately (script is loaded in <head>).
  // Never leaves a rejected promise behind: 401 redirects to login, other
  // failures (including the fetch timeout) fall back to local preview mode.
  var mePromise = apiFetch('/api/auth/me')
    .then(function (r) {
      if (r.status === 401) { state.unreachable = false; redirectToLogin(); return null; }
      if (!r.ok) throw new Error('http ' + r.status);
      return r.json();
    })
    .then(function (me) {
      if (!me) return null;
      state.ready = true; state.user = me; return me;
    })
    .catch(function () {
      state.unreachable = true;
      showGateOverlay('تعذّر الاتصال بخادم منصة إدارة المخاطر. في وضع المعاينة المحلي يعمل النظام بالسلوك الأصلي (مسودة محلية على هذا الجهاز فقط)، ولن يتم حفظ شيء مركزياً.', true);
      return null;
    });

  function loadTicket() {
    if (!ticketParam || !state.ready) return Promise.resolve(null);
    return apiFetch('/api/tickets/' + encodeURIComponent(ticketParam))
      .then(function (r) { return r.ok ? r.json() : null; })
      // Ticket detail endpoint wraps the ticket: { ticket, activities, schedules, permissions }.
      .then(function (payload) { var t = (payload && payload.ticket) || payload || null; state.ticket = t; return t; })
      .catch(function () { return null; });
  }

  function prefillFromTicket(t) {
    if (!t) return;
    function setIfEmpty(id, value) {
      var el = document.getElementById(id);
      if (el && !el.value && value) el.value = value;
    }
    setIfEmpty('branch', t.branch_name || '');
    setIfEmpty('clientName', t.customer_name || '');
    setIfEmpty('visitDate', t.scheduled_visit_date || '');
    setIfEmpty('officerName', t.assigned_officer_name || '');
    // Wizard init (no-draft branch) defaults visitDate to today AFTER this prefill.
    // If no central/local draft took over, restore the ticket date over that default.
    if (t.scheduled_visit_date) {
      setTimeout(function () {
        if (state.draftLoaded) return;
        var el = document.getElementById('visitDate');
        if (!el || !el.value) return;
        var now = new Date();
        var today = now.getFullYear() + '-' + ('0' + (now.getMonth() + 1)).slice(-2) + '-' + ('0' + now.getDate()).slice(-2);
        if (el.value === today) el.value = t.scheduled_visit_date;
      }, 700);
    }
  }

  function currentDraftData() {
    try {
      if (typeof window.saveDraft === 'function') window.saveDraft();
      var raw = localStorage.getItem(DRAFT_KEY);
      return raw ? JSON.parse(raw) : null;
    } catch (e) { return null; }
  }

  function submitReport(reason) {
    if (!ticketParam || !state.ready) return Promise.resolve(false);
    var draft = currentDraftData();
    var plain = '';
    try { if (typeof window.buildPlainText === 'function') plain = window.buildPlainText(); } catch (e) {}
    var html = '';
    var rb = document.getElementById('reportBody');
    if (rb) html = rb.innerHTML;
    return apiFetch('/api/tickets/' + encodeURIComponent(ticketParam) + '/report/submit', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ draft_data: draft, plain_text: plain, html_snapshot: html, source: reason }),
    }).then(function (r) { return r.ok; }).catch(function () { return false; });
  }

  window.RiskBridge = {
    user: null,

    /* Called by the wizard init (RISK-INTEGRATION hook) before original restore. */
    prepareInitialDraft: function () {
      return mePromise.then(function () {
        if (!state.ready || !ticketParam) return null;
        return loadTicket()
          .then(function (t) {
            prefillFromTicket(t);
            return apiFetch('/api/tickets/' + encodeURIComponent(ticketParam) + '/report-draft');
          })
          .then(function (r) { return r && r.ok ? r.json() : null; })
          .then(function (payload) {
            if (payload && payload.draft_data) {
              state.draftLoaded = true;
              try { localStorage.setItem(DRAFT_KEY, JSON.stringify(payload.draft_data)); } catch (e) {}
            }
            return payload;
          })
          .catch(function () { return null; });
      });
    },

    /* Called from saveDraft() after the original localStorage write. */
    onDraftLocalSaved: function (data) {
      if (!ticketParam || !state.ready) return;
      clearTimeout(state.saveTimer);
      state.saveTimer = setTimeout(function () {
        apiFetch('/api/tickets/' + encodeURIComponent(ticketParam) + '/report-draft', {
          method: 'PUT',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({ draft_data: data }),
        }).catch(function () { /* retry on next save */ });
      }, 800);
    },

    /* Called after generateReport() built the preview (original output untouched). */
    onReportGenerated: function () { submitReport('generated'); },

    /* Called at the top of copyReport() (original copy flow continues unchanged). */
    onReportCopyRequested: function () { submitReport('copied'); },
  };

  // iScore pages have no wizard init hook; still load session + ticket prefill if any.
  document.addEventListener('DOMContentLoaded', function () {
    if (ticketParam) {
      mePromise.then(function () { return loadTicket(); }).then(prefillFromTicket).catch(function () {});
    }
  });
})();
