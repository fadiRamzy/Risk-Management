/* Risk Management platform — shared API client + UI helpers.
   All data comes from the central Rust/PostgreSQL API (same origin, HttpOnly cookie). */
window.RM = (function () {
  'use strict';

  var ROLE_LABELS = {
    risk_officer: 'مسؤول مخاطر',
    senior_risk_officer: 'مسؤول مخاطر أول',
    risk_team_leader: 'قائد فريق المخاطر',
    risk_supervisor: 'مشرف مخاطر',
    risk_area_manager: 'مدير منطقة مخاطر',
    risk_department_manager: 'مدير إدارة المخاطر',
  };

  var STATUS_LABELS = {
    new: 'جديدة — بانتظار إجراءات الموظف',
    scheduled: 'مجدولة — العميل متاح',
    awaiting_reschedule: 'بانتظار تحديد موعد جديد',
    en_route: 'في الطريق للزيارة',
    visit_in_progress: 'الزيارة جارية',
    visit_completed: 'اكتملت الزيارة — بانتظار التقرير',
    report_submitted: 'تم إرسال التقرير — بانتظار المراجعة',
    correction_requested: 'مطلوب تصحيح التقرير',
    closed: 'مغلقة — تم تسجيل القرار النهائي',
    cancelled: 'ملغاة',
  };

  var ACTION_LABELS = {
    created: 'تم إنشاء التذكرة',
    assigned: 'تم تعيين الموظف المسؤول',
    reassigned: 'تمت إعادة تعيين الموظف المسؤول',
    manager_changed: 'تم تغيير المدير المسؤول',
    scheduled: 'تم تحديد موعد الزيارة',
    rescheduled: 'تمت إعادة الجدولة',
    admin_approval_recorded: 'تم تسجيل نتيجة الاعتماد الإداري (خارج المنصة)',
    availability_recorded: 'تم تسجيل تأكيد توفر العميل',
    movement_started: 'بدأ التحرك للزيارة',
    visit_started: 'بدأت الزيارة الميدانية',
    visit_completed: 'اكتملت الزيارة الميدانية',
    note_added: 'ملاحظة جديدة',
    report_submitted: 'تم إرسال التقرير',
    correction_requested: 'طلب المدير تصحيح التقرير',
    final_decision_recorded: 'تم تسجيل القرار النهائي',
    ticket_cancelled: 'تم إلغاء التذكرة',
  };

  function esc(s) {
    if (s === null || s === undefined) return '';
    return String(s).replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;');
  }

  function apiCall(path, opts) {
    opts = opts || {};
    opts.credentials = 'same-origin';
    opts.headers = Object.assign({ Accept: 'application/json' }, opts.headers || {});
    return fetch(path, opts).then(function (r) {
      return r.json().catch(function () { return {}; }).then(function (body) {
        if (!r.ok) {
          var err = new Error((body && body.error && body.error.message) || ('HTTP ' + r.status));
          err.status = r.status;
          err.code = body && body.error && body.error.code;
          err.retryAfter = parseInt(r.headers.get('Retry-After') || '', 10) || null;
          throw err;
        }
        return body;
      });
    });
  }

  function showNotice(text, kind) {
    var host = document.getElementById('apiNotice');
    if (!host) return;
    host.innerHTML = '<div class="alert ' + (kind === 'error' ? 'alert-error' : 'alert-info') + '">' + esc(text) + '</div>';
  }

  var api = {
    user: null,

    api: apiCall,
    esc: esc,

    requireSession: function () {
      return apiCall('/api/auth/me').then(function (u) {
        api.user = u;
        fillHeader(u);
        return u;
      }).catch(function (e) {
        if (e.code === 'password_change_required') {
          if (location.pathname !== '/change-password.html') {
            var next = encodeURIComponent(location.pathname + location.search);
            location.href = '/change-password.html?next=' + next;
          }
        } else if (e.status === 401) {
          var next = encodeURIComponent(location.pathname + location.search);
          location.href = '/login.html?next=' + next;
        } else {
          showNotice('تعذّر الاتصال بخادم المنصة. تحقق من تشغيل الخادم المركزي ثم أعد تحميل الصفحة.', 'error');
        }
        throw e;
      });
    },

    logout: function () {
      apiCall('/api/auth/logout', { method: 'POST' }).catch(function () {}).then(function () {
        location.href = '/login.html';
      });
    },

    postJson: function (path, data) {
      return apiCall(path, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(data) });
    },
    putJson: function (path, data) {
      return apiCall(path, { method: 'PUT', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(data) });
    },
    patchJson: function (path, data) {
      return apiCall(path, { method: 'PATCH', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(data) });
    },

    roleLabel: function (r) { return ROLE_LABELS[r] || r || ''; },
    statusLabel: function (s) { return STATUS_LABELS[s] || s || ''; },
    actionLabel: function (a) { return ACTION_LABELS[a] || a || ''; },

    statusBadge: function (s) {
      var cls = 'badge';
      if (s === 'scheduled' || s === 'visit_completed' || s === 'report_submitted' || s === 'closed') cls += ' green';
      else if (s === 'awaiting_reschedule' || s === 'correction_requested') cls += ' amber';
      else if (s === 'cancelled') cls += ' red';
      else if (s === 'en_route' || s === 'visit_in_progress') cls += ' green';
      return '<span class="' + cls + '">' + esc(api.statusLabel(s)) + '</span>';
    },

    fmtDate: function (d) {
      if (!d) return '—';
      var p = String(d).split('-');
      if (p.length !== 3) return esc(d);
      return p[2] + '/' + p[1] + '/' + p[0];
    },

    fmtDateTime: function (iso) {
      if (!iso) return '—';
      var d = new Date(iso);
      if (isNaN(d.getTime())) return esc(iso);
      return d.toLocaleString('ar-EG', { dateStyle: 'medium', timeStyle: 'short' });
    },

    fmtMoney: function (v) {
      if (v === null || v === undefined || v === '') return '—';
      var n = Number(v);
      if (isNaN(n)) return esc(v);
      return n.toLocaleString('ar-EG') + ' جنيه';
    },

    showNotice: showNotice,
    showError: function (e) { showNotice(e && e.message ? e.message : 'حدث خطأ غير متوقع', 'error'); },
  };

  function fillHeader(u) {
    var nameEl = document.getElementById('headerUserName');
    if (nameEl) nameEl.textContent = u.full_name + ' (' + api.roleLabel(u.role) + ')';
    var logoutBtn = document.getElementById('logoutBtn');
    if (logoutBtn) logoutBtn.addEventListener('click', function () { api.logout(); });

    // Nav visibility by role (server still enforces every permission).
    var isMgmt = !!u.is_management;
    var isDept = u.role === 'risk_department_manager';
    toggle('navNewTicket', isMgmt);
    toggle('navUsers', isDept);
    toggle('navAudit', isDept);
    toggle('navGeo', isMgmt);
  }

  function toggle(id, show) {
    var el = document.getElementById(id);
    if (el) el.classList.toggle('hidden', !show);
  }

  return api;
})();
