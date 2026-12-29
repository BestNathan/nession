/* Interactive Work V1 design prototype (#2541).
 * Pure-reference multi-source model + M:N Session bindings + A+B dispatch.
 * Zero network calls, storage writes, or production side effects. */
(function () {
  "use strict";

  var product = document.getElementById("work-product");
  var page = document.querySelector("[data-np-root]");
  if (!product || !page) return;

  var agents = [
    { agent_id: "mac-studio", label: "mac-studio", status: "online" },
    { agent_id: "dev-box-01", label: "dev-box-01", status: "online" }
  ];

  var sessions = [
    { agent_id: "mac-studio", session_id: "dev-session", instance_id: "inst_dev_01", runtime: "online", cwd: "~/workspace/nession" },
    { agent_id: "dev-box-01", session_id: "review-session", instance_id: "inst_rev_01", runtime: "online", cwd: "~/workspace/nession" },
    { agent_id: "dev-box-01", session_id: "hotfix-session", instance_id: "inst_hot_01", runtime: "exited", cwd: "~/workspace/nession" }
  ];

  /* Server table 1: native_works (internal Nession-owned Works only). */
  var nativeWorks = [
    {
      work_id: "work-101",
      title: "Stabilize Session reconnect scroll buffer",
      description: "Ensure Terminal viewport scrollback aligns after temporary WebSocket drop without clipping active TUI lines.",
      status: "in_progress",
      project_id: "nession-core",
      updated_at: "2026-12-29 10:15"
    },
    {
      work_id: "work-102",
      title: "Clean up orphaned tmux worktrees",
      description: "Surface stale worktrees safely and require explicit confirmation before deleting local directories.",
      status: "open",
      project_id: "",
      updated_at: "2026-12-28 17:40"
    },
    {
      work_id: "work-103",
      title: "Verify mobile App safe-area padding",
      description: "Confirm bottom capability capsule clears home indicator across 375px and 390px viewports.",
      status: "done",
      project_id: "nession-web",
      updated_at: "2026-12-27 14:22"
    }
  ];

  /* External source fixture (GitHub Issue adapter, read-only via nession-github).
   * Never persisted into Server DB; only WorkRef keys are referenced by bindings. */
  var githubRepo = { host: "github.com", owner: "example", repo: "nession" };
  var githubIssues = [
    {
      number: 2541,
      title: "Work V1: pure-reference multi-source Work capability",
      description: "Provide a source-isolated Work capability inside WorkspaceShell with pure-reference WorkRef bindings to Sessions and prompt-confirmed Coding Agent dispatch.",
      state: "open",
      labels: ["requirement", "web", "backend"],
      author: "nathan",
      updated_at: "2026-12-29 11:30",
      url: "https://github.com/example/nession/issues/2541"
    },
    {
      number: 2548,
      title: "Clarify Session offline vs exited badge copy",
      description: "Keep Agent connectivity separate from tmux Session lifecycle so users do not mistake reconnect for lost work.",
      state: "open",
      labels: ["ux", "web"],
      author: "alex",
      updated_at: "2026-12-28 09:12",
      url: "https://github.com/example/nession/issues/2548"
    },
    {
      number: 2553,
      title: "Expose Git remote host mismatch diagnostic in GitHub tab",
      description: "Report HostNotAllowed clearly without falling back to unverified URLs.",
      state: "closed",
      labels: ["bug", "security"],
      author: "maya",
      updated_at: "2026-12-26 16:05",
      url: "https://github.com/example/nession/issues/2553"
    }
  ];

  /* Server table 2: work_session_bindings (M:N, pure reference, zero external body copy). */
  var bindings = [
    {
      binding_id: "wb-01",
      work_ref_kind: "github_issue",
      work_ref_key: "github.com/example/nession#2541",
      agent_id: "mac-studio",
      session_id: "dev-session",
      instance_id: "inst_dev_01",
      relation_state: "active",
      sort_order: 1,
      dispatch_meta: { provider_id: "Claude Code", operation_request_id: "req_8f21a", dispatched_at: "10:42" }
    },
    {
      binding_id: "wb-02",
      work_ref_kind: "github_issue",
      work_ref_key: "github.com/example/nession#2541",
      agent_id: "dev-box-01",
      session_id: "review-session",
      instance_id: "inst_rev_01",
      relation_state: "queued",
      sort_order: 1,
      dispatch_meta: null
    },
    {
      binding_id: "wb-03",
      work_ref_kind: "native",
      work_ref_key: "work-101",
      agent_id: "mac-studio",
      session_id: "dev-session",
      instance_id: "inst_dev_01",
      relation_state: "queued",
      sort_order: 2,
      dispatch_meta: null
    },
    {
      binding_id: "wb-04",
      work_ref_kind: "native",
      work_ref_key: "work-103",
      agent_id: "mac-studio",
      session_id: "dev-session",
      instance_id: "inst_dev_01",
      relation_state: "done",
      sort_order: 3,
      dispatch_meta: null
    },
    {
      binding_id: "wb-05",
      work_ref_kind: "native",
      work_ref_key: "work-102",
      agent_id: "dev-box-01",
      session_id: "hotfix-session",
      instance_id: "inst_hot_01",
      relation_state: "active",
      sort_order: 1,
      dispatch_meta: null
    }
  ];

  var nextWorkSeq = 104;
  var nextBindingSeq = 6;
  var nextSessionSeq = 2;
  var nextReqSeq = 1;

  var state = {
    fixture: "normal",           // normal | no-github | github-offline | agent-busy
    mobile: false,
    sidebarCollapsed: false,
    surface: "workspace",        // workspace | terminal
    terminalContext: false,
    capability: "work",          // files | git | work
    sourceTab: "nession",        // nession | github | session
    nativeFilter: "all",         // all | open | in_progress | done
    selectedSession: "dev-session",
    selectedRef: null,           // { kind, key } | null
    creatingWork: false,
    editingWork: false,
    confirmDelete: false,
    panelMode: null,             // null | bind | new-session | dispatch
    lastReceipt: null,           // { ok, text }
    toast: "",
    form: {
      title: "", description: "", status: "open", project_id: "",
      bindSession: "review-session", bindState: "queued",
      newSessionName: "", newSessionAgent: "mac-studio",
      dispatchSession: "dev-session", dispatchProvider: "Claude Code", dispatchPrompt: ""
    }
  };

  function safe(value) {
    return String(value == null ? "" : value).replace(/[&<>"']/g, function (c) {
      return { "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c];
    });
  }

  function canonicalRef(kind, key) {
    return kind + ":" + key;
  }

  function shortRefLabel(kind, key) {
    if (kind === "github_issue") {
      var hash = key.indexOf("#");
      return hash >= 0 ? "GitHub · " + key.slice(key.indexOf("/") + 1) : "GitHub · " + key;
    }
    return "Nession · " + key;
  }

  function isGithubReadable() {
    return state.fixture !== "no-github" && state.fixture !== "github-offline";
  }

  function githubError() {
    if (state.fixture === "no-github") {
      return { code: "NoGithubRemote", message: "The current Session working directory has no authorized GitHub remote (via nession-github)." };
    }
    if (state.fixture === "github-offline") {
      return { code: "AccessDenied / NetworkUnavailable", message: "Cannot reach GitHub API or credentials are unavailable. Nession stores zero local copies of external issue content." };
    }
    return null;
  }

  function findNative(key) {
    return nativeWorks.find(function (w) { return w.work_id === key; }) || null;
  }

  function findGithubByKey(key) {
    if (!isGithubReadable()) return null;
    return githubIssues.find(function (iss) {
      return githubIssueKey(iss.number) === key;
    }) || null;
  }

  function githubIssueKey(num) {
    return githubRepo.host + "/" + githubRepo.owner + "/" + githubRepo.repo + "#" + num;
  }

  function findSession(sessionId) {
    return sessions.find(function (s) { return s.session_id === sessionId; }) || null;
  }

  function bindingsForWork(kind, key) {
    return bindings.filter(function (b) {
      return b.work_ref_kind === kind && b.work_ref_key === key;
    });
  }

  function bindingsForSession(sessionId) {
    return bindings.filter(function (b) { return b.session_id === sessionId; });
  }

  function resolveWorkRecord(kind, key) {
    if (kind === "native") {
      var nw = findNative(key);
      if (!nw) return null;
      return {
        kind: "native",
        key: nw.work_id,
        title: nw.title,
        description: nw.description,
        status: nw.status,
        rawStatus: nw.status,
        project_id: nw.project_id,
        updated_at: nw.updated_at,
        url: null,
        labels: [],
        author: null,
        capabilities: { canCreate: true, canEdit: true, canDelete: true, canRefresh: false, isExternal: false }
      };
    }
    if (kind === "github_issue") {
      var gh = findGithubByKey(key);
      if (!gh) return null;
      return {
        kind: "github_issue",
        key: key,
        number: gh.number,
        title: gh.title,
        description: gh.description,
        status: gh.state === "closed" ? "done" : "open",
        rawStatus: gh.state,
        project_id: "",
        updated_at: gh.updated_at,
        url: gh.url,
        labels: gh.labels || [],
        author: gh.author,
        capabilities: { canCreate: false, canEdit: false, canDelete: false, canRefresh: true, isExternal: true }
      };
    }
    return null;
  }

  function statusLabel(st) {
    if (st === "in_progress") return "In progress";
    if (st === "open") return "Open";
    if (st === "done") return "Done";
    if (st === "active") return "Active";
    if (st === "queued") return "Queued";
    return st;
  }

  function badge(text, cls) {
    return '<span class="wk-badge' + (cls ? " " + safe(cls) : "") + '">' + safe(text) + "</span>";
  }

  function buildPrefilledPrompt(record) {
    var lines = [
      "WorkRef: " + canonicalRef(record.kind, record.key),
      "Title: " + record.title
    ];
    if (record.description) lines.push("", record.description);
    lines.push("", "Please review this work item and propose the next concrete step.");
    return lines.join("\n");
  }

  function addOrUpdateBinding(kind, key, sessionObj, relationState, dispatchMeta) {
    var existing = bindings.find(function (b) {
      return b.work_ref_kind === kind &&
        b.work_ref_key === key &&
        b.agent_id === sessionObj.agent_id &&
        b.session_id === sessionObj.session_id &&
        b.instance_id === sessionObj.instance_id;
    });
    if (existing) {
      if (!dispatchMeta) return { ok: false, duplicate: true, binding: existing };
      existing.relation_state = relationState;
      existing.dispatch_meta = dispatchMeta;
      return { ok: true, updated: true, binding: existing };
    }
    var row = {
      binding_id: "wb-" + String(nextBindingSeq++).padStart(2, "0"),
      work_ref_kind: kind,
      work_ref_key: key,
      agent_id: sessionObj.agent_id,
      session_id: sessionObj.session_id,
      instance_id: sessionObj.instance_id,
      relation_state: relationState,
      sort_order: bindingsForSession(sessionObj.session_id).length + 1,
      dispatch_meta: dispatchMeta || null
    };
    bindings.push(row);
    return { ok: true, created: true, binding: row };
  }

  function renderBindingPills(kind, key) {
    var list = bindingsForWork(kind, key);
    if (!list.length) return "";
    return '<div class="wk-binding-pills">' + list.map(function (b) {
      var s = findSession(b.session_id);
      var rt = s ? s.runtime : "exited";
      return '<span class="wk-pill"><span class="wk-dot ' + safe(rt) + '"></span>' +
        safe(b.session_id) + " · " + badge(statusLabel(b.relation_state), b.relation_state) + "</span>";
    }).join("") + "</div>";
  }

  function renderSidebar() {
    if (state.mobile) return "";
    var collapsed = state.sidebarCollapsed;
    if (collapsed) {
      return '<aside class="wk-web-sidebar collapsed" data-testid="sidebar" aria-label="Navigation rail">' +
        '<div class="wk-sidebar-top"><button type="button" class="wk-icon-btn" data-action="sidebar-expand" aria-label="Expand sidebar">»</button></div>' +
        '<span class="wk-rail-count">' + sessions.length + " sessions</span></aside>";
    }
    var agentRows = agents.map(function (a) {
      return '<div class="wk-agent-row"><span class="wk-dot ' + safe(a.status) + '"></span><span>' + safe(a.label) + "</span><small>" + safe(a.status) + "</small></div>";
    }).join("");
    var sessionRows = sessions.map(function (s) {
      var count = bindingsForSession(s.session_id).length;
      return '<button type="button" class="wk-session-row' + (state.selectedSession === s.session_id ? " selected" : "") + '" data-action="select-session" data-value="' + safe(s.session_id) + '">' +
        '<span class="wk-session-row-top"><span class="wk-dot ' + safe(s.runtime) + '"></span><strong>' + safe(s.session_id) + "</strong></span>" +
        "<small>" + safe(s.agent_id) + " · " + safe(s.runtime) + (count ? " · " + count + " work" : "") + "</small></button>";
    }).join("");
    return '<aside class="wk-web-sidebar" data-testid="sidebar" aria-label="Agents and Sessions">' +
      '<div class="wk-sidebar-top"><span class="wk-brand">Nession</span>' +
      '<button type="button" class="wk-icon-btn" data-action="sidebar-collapse" aria-label="Collapse sidebar">«</button></div>' +
      '<div class="wk-sidebar-label">Agents</div>' + agentRows +
      '<div class="wk-session-divider"><span>Sessions</span><span>' + sessions.length + "</span></div>" +
      '<div class="wk-session-list">' + sessionRows + "</div>" +
      '<div class="wk-sidebar-status"><span>Active: ' + safe(state.selectedSession) + "</span><span>Mock</span></div></aside>";
  }

  function renderAppHeader() {
    if (!state.mobile || state.surface !== "workspace") return "";
    var title = "Work";
    var backLabel = "Back to Terminal";
    if (state.capability === "files") {
      title = "Files";
    } else if (state.capability === "git") {
      title = "Git";
    } else if (state.creatingWork) {
      title = "New Work";
      backLabel = "Back to Work";
    } else if (state.selectedRef) {
      var rec = resolveWorkRecord(state.selectedRef.kind, state.selectedRef.key);
      title = rec ? rec.title : shortRefLabel(state.selectedRef.kind, state.selectedRef.key);
      backLabel = "Back to Work";
    }
    return '<header class="wk-app-header" data-testid="app-page-header" aria-label="Workspace navigation">' +
      '<button type="button" class="wk-app-back" data-action="back" aria-label="' + safe(backLabel) + '">‹</button>' +
      '<h1 class="wk-app-title">' + safe(title) + "</h1></header>";
  }

  function renderSourceTabs() {
    var ghCount = isGithubReadable() ? githubIssues.length : "!";
    var curCount = bindingsForSession(state.selectedSession).length;
    return '<div class="wk-source-tabs" role="tablist" aria-label="Work sources">' +
      '<button type="button" role="tab" class="wk-source-tab" data-action="source-tab" data-value="nession" aria-selected="' + (state.sourceTab === "nession") + '">Nession <span class="wk-count">' + nativeWorks.length + "</span></button>" +
      '<button type="button" role="tab" class="wk-source-tab" data-action="source-tab" data-value="github" aria-selected="' + (state.sourceTab === "github") + '">GitHub <span class="wk-count">' + safe(ghCount) + "</span></button>" +
      '<button type="button" role="tab" class="wk-source-tab" data-action="source-tab" data-value="session" aria-selected="' + (state.sourceTab === "session") + '">Current Session <span class="wk-count">' + curCount + "</span></button>" +
      "</div>";
  }

  function renderNativeTab() {
    var filters = [["all", "All"], ["open", "Open"], ["in_progress", "In progress"], ["done", "Done"]];
    var filtered = nativeWorks.filter(function (w) {
      return state.nativeFilter === "all" || w.status === state.nativeFilter;
    });
    var rows = filtered.map(function (w) {
      return '<article class="wk-row" data-work-ref="native:' + safe(w.work_id) + '">' +
        '<div class="wk-row-main">' +
        '<button type="button" class="wk-row-title-btn" data-action="open-work" data-kind="native" data-key="' + safe(w.work_id) + '">' + safe(w.title) + "</button>" +
        '<div class="wk-row-meta"><span class="wk-mono">native:' + safe(w.work_id) + "</span>" +
        badge(statusLabel(w.status), w.status) +
        (w.project_id ? badge(w.project_id) : "") +
        "</div>" + renderBindingPills("native", w.work_id) + "</div>" +
        '<div class="wk-row-actions"><button type="button" class="wk-btn sm" data-action="open-work" data-kind="native" data-key="' + safe(w.work_id) + '">Open</button></div></article>';
    }).join("");

    return '<div class="wk-toolbar">' +
      '<div class="wk-filter-row" aria-label="Filter Nession works">' + filters.map(function (f) {
        return '<button type="button" class="wk-chip" data-action="native-filter" data-value="' + f[0] + '" aria-pressed="' + (state.nativeFilter === f[0]) + '">' + f[1] + "</button>";
      }).join("") + "</div>" +
      '<button type="button" class="wk-btn primary sm" data-action="open-create">+ New Work</button></div>' +
      (filtered.length
        ? '<div class="wk-list" data-testid="nession-work-list">' + rows + "</div>"
        : '<div class="wk-empty"><h3>No matching Nession Work</h3><p>Create a new internal Work or switch the status filter.</p></div>');
  }

  function renderGithubTab() {
    var err = githubError();
    if (err) {
      return '<div class="wk-toolbar"><span class="wk-mono">Source adapter: nession-github (#1290)</span>' +
        '<button type="button" class="wk-btn sm" data-action="refresh-github">Retry</button></div>' +
        '<div class="wk-empty" data-testid="github-source-error"><h3>' + safe(err.code) + "</h3>" +
        "<p>" + safe(err.message) + "</p>" +
        '<button type="button" class="wk-btn sm" data-action="source-tab" data-value="nession">Switch to Nession Works</button></div>';
    }
    var rows = githubIssues.map(function (iss) {
      var key = githubIssueKey(iss.number);
      var normStatus = iss.state === "closed" ? "done" : "open";
      return '<article class="wk-row" data-work-ref="github_issue:' + safe(key) + '">' +
        '<div class="wk-row-main">' +
        '<button type="button" class="wk-row-title-btn" data-action="open-work" data-kind="github_issue" data-key="' + safe(key) + '">#' + safe(iss.number) + " " + safe(iss.title) + "</button>" +
        '<div class="wk-row-meta"><span class="wk-mono">' + safe(key) + "</span>" +
        badge(iss.state, normStatus) +
        (iss.labels || []).map(function (l) { return badge(l); }).join("") +
        "</div>" + renderBindingPills("github_issue", key) + "</div>" +
        '<div class="wk-row-actions">' +
        '<button type="button" class="wk-btn sm" data-action="open-work" data-kind="github_issue" data-key="' + safe(key) + '">Open</button>' +
        '<a class="wk-btn sm" href="' + safe(iss.url) + '" target="_blank" rel="noopener noreferrer">GitHub ↗</a>' +
        "</div></article>";
    }).join("");

    return '<div class="wk-toolbar">' +
      '<div class="wk-filter-row"><span class="wk-badge github">Read-only · ' + safe(githubRepo.owner + "/" + githubRepo.repo) + '</span>' +
      '<span class="wk-mono">derived from ' + safe(state.selectedSession) + " remote</span></div>" +
      '<button type="button" class="wk-btn sm" data-action="refresh-github">Refresh</button></div>' +
      '<div class="wk-list" data-testid="github-work-list">' + rows + "</div>" +
      '<p class="wk-source-note">External issue content is fetched live through <code>nession-github</code> and never persisted into Server DB. Only <code>WorkRef</code> + Session bindings are stored locally.</p>';
  }

  function renderCurrentSessionTab() {
    var list = bindingsForSession(state.selectedSession);
    var cur = findSession(state.selectedSession);
    var header = '<div class="wk-toolbar">' +
      '<div class="wk-filter-row"><strong>' + safe(state.selectedSession) + "</strong>" +
      (cur ? badge(cur.runtime, cur.runtime === "online" ? "active" : "done") : "") +
      '<span class="wk-mono">' + list.length + " bound work(s)</span></div>" +
      '<span class="wk-mono">Changing relation state never edits GitHub</span></div>';

    if (!list.length) {
      return header + '<div class="wk-empty"><h3>No Work bound to this Session</h3>' +
        "<p>Open any Work from Nession or GitHub to bind or dispatch it to " + safe(state.selectedSession) + ".</p></div>";
    }

    var err = githubError();
    var body = list.map(function (b) {
      var rec = resolveWorkRecord(b.work_ref_kind, b.work_ref_key);
      if (!rec && b.work_ref_kind === "github_issue") {
        var reason = err ? err.code + ": " + err.message : "External reference unavailable.";
        return '<article class="wk-placeholder" data-testid="degraded-ref-placeholder" data-work-ref="' + safe(canonicalRef(b.work_ref_kind, b.work_ref_key)) + '">' +
          '<div class="wk-placeholder-head">' +
          '<div><strong>' + safe(shortRefLabel(b.work_ref_kind, b.work_ref_key)) + "</strong> " +
          badge("Unavailable reference", "queued") + " " + badge(statusLabel(b.relation_state), b.relation_state) + "</div>" +
          '<div class="wk-binding-controls">' +
          '<button type="button" class="wk-btn sm" data-action="refresh-github">Retry</button>' +
          '<a class="wk-btn sm" href="https://' + safe(b.work_ref_key.replace("#", "/issues/")) + '" target="_blank" rel="noopener noreferrer">Open URL ↗</a>' +
          '<button type="button" class="wk-btn sm danger" data-action="unbind" data-binding-id="' + safe(b.binding_id) + '">Unbind</button>' +
          "</div></div>" +
          '<p class="wk-mono">' + safe(canonicalRef(b.work_ref_kind, b.work_ref_key)) + "</p>" +
          "<p>" + safe(reason) + " Binding is preserved without showing stale cached content.</p></article>";
      }
      if (!rec) return "";
      return '<article class="wk-binding-card" data-binding-id="' + safe(b.binding_id) + '">' +
        '<div class="wk-binding-info">' +
        '<div class="wk-binding-title">' +
        '<button type="button" class="wk-row-title-btn" data-action="open-work" data-kind="' + safe(rec.kind) + '" data-key="' + safe(rec.key) + '">' + safe(rec.title) + "</button>" +
        badge(rec.kind === "native" ? "Nession" : "GitHub", rec.kind === "github_issue" ? "github" : "") +
        badge(statusLabel(b.relation_state), b.relation_state) +
        "</div>" +
        '<div class="wk-binding-meta"><span class="wk-mono">' + safe(canonicalRef(rec.kind, rec.key)) + "</span>" +
        (b.dispatch_meta ? '<span>Dispatched via ' + safe(b.dispatch_meta.provider_id) + " (" + safe(b.dispatch_meta.operation_request_id) + ")</span>" : "") +
        "</div></div>" +
        '<div class="wk-binding-controls">' +
        '<select aria-label="Relation state for ' + safe(rec.title) + '" data-action="change-relation" data-binding-id="' + safe(b.binding_id) + '">' +
        '<option value="active"' + (b.relation_state === "active" ? " selected" : "") + '>active</option>' +
        '<option value="queued"' + (b.relation_state === "queued" ? " selected" : "") + '>queued</option>' +
        '<option value="done"' + (b.relation_state === "done" ? " selected" : "") + '>done</option>' +
        "</select>" +
        '<button type="button" class="wk-btn sm" data-action="open-work" data-kind="' + safe(rec.kind) + '" data-key="' + safe(rec.key) + '">Open</button>' +
        '<button type="button" class="wk-btn sm danger" data-action="unbind" data-binding-id="' + safe(b.binding_id) + '">Unbind</button>' +
        "</div></article>";
    }).join("");

    return header + '<div class="wk-binding-list" data-testid="current-session-bindings">' + body + "</div>";
  }

  function renderCreateWorkForm() {
    return '<div class="wk-body">' +
      '<div class="wk-local-back"><button type="button" class="wk-btn quiet sm" data-action="back">← Back to Work</button></div>' +
      (state.mobile ? "" : '<div class="wk-kicker">WORKSPACE / WORK / NESSION</div><h1>New Work</h1>') +
      '<form class="wk-form" id="work-create-form">' +
      '<div class="wk-field"><label for="wf-title">Title (required)</label>' +
      '<input id="wf-title" type="text" value="' + safe(state.form.title) + '" placeholder="Describe the work outcome"></div>' +
      '<div class="wk-field"><label for="wf-desc">Description</label>' +
      '<textarea id="wf-desc" placeholder="Plain text or Markdown context...">' + safe(state.form.description) + "</textarea></div>" +
      '<div class="wk-form-grid">' +
      '<div class="wk-field"><label for="wf-status">Status</label>' +
      '<select id="wf-status"><option value="open"' + (state.form.status === "open" ? " selected" : "") + '>Open</option>' +
      '<option value="in_progress"' + (state.form.status === "in_progress" ? " selected" : "") + '>In progress</option>' +
      '<option value="done"' + (state.form.status === "done" ? " selected" : "") + ">Done</option></select></div>" +
      '<div class="wk-field"><label for="wf-project">Project (optional)</label>' +
      '<input id="wf-project" type="text" value="' + safe(state.form.project_id) + '" placeholder="e.g. nession-core"></div></div>' +
      '<div class="wk-form-actions">' +
      '<button type="submit" class="wk-btn primary">Create Native Work</button>' +
      '<button type="button" class="wk-btn" data-action="back">Cancel</button></div></form></div>';
  }

  function renderDetailPanelForms(rec) {
    if (state.panelMode === "bind") {
      var opts = sessions.map(function (s) {
        return '<option value="' + safe(s.session_id) + '"' + (state.form.bindSession === s.session_id ? " selected" : "") + ">" + safe(s.session_id) + " (" + safe(s.agent_id) + " · " + safe(s.runtime) + ")</option>";
      }).join("");
      return '<form class="wk-form" id="work-bind-form"><h3>Bind existing Session (Flow A-1)</h3>' +
        '<div class="wk-form-grid">' +
        '<div class="wk-field"><label for="wb-session">Session</label><select id="wb-session">' + opts + "</select></div>" +
        '<div class="wk-field"><label for="wb-state">Relation state</label><select id="wb-state">' +
        '<option value="active"' + (state.form.bindState === "active" ? " selected" : "") + '>active</option>' +
        '<option value="queued"' + (state.form.bindState === "queued" ? " selected" : "") + ">queued</option></select></div></div>" +
        '<div class="wk-form-actions"><button type="submit" class="wk-btn primary sm">Bind Session</button>' +
        '<button type="button" class="wk-btn sm" data-action="close-panel">Cancel</button></div></form>';
    }
    if (state.panelMode === "new-session") {
      var agentOpts = agents.map(function (a) {
        return '<option value="' + safe(a.agent_id) + '"' + (state.form.newSessionAgent === a.agent_id ? " selected" : "") + ">" + safe(a.label) + " (" + safe(a.status) + ")</option>";
      }).join("");
      return '<form class="wk-form" id="work-new-session-form"><h3>New Session &amp; auto-bind (Flow A-2)</h3>' +
        '<div class="wk-form-grid">' +
        '<div class="wk-field"><label for="wns-name">Session name</label><input id="wns-name" type="text" value="' + safe(state.form.newSessionName) + '" placeholder="e.g. fix-2541"></div>' +
        '<div class="wk-field"><label for="wns-agent">Agent</label><select id="wns-agent">' + agentOpts + "</select></div></div>" +
        '<div class="wk-form-actions"><button type="submit" class="wk-btn primary sm">Create &amp; Bind Active</button>' +
        '<button type="button" class="wk-btn sm" data-action="close-panel">Cancel</button></div></form>';
    }
    if (state.panelMode === "dispatch") {
      var dOpts = sessions.map(function (s) {
        return '<option value="' + safe(s.session_id) + '"' + (state.form.dispatchSession === s.session_id ? " selected" : "") + ">" + safe(s.session_id) + " (" + safe(s.runtime) + ")</option>";
      }).join("");
      return '<form class="wk-form" id="work-dispatch-form"><h3>Dispatch to Coding Agent (Flow B)</h3>' +
        '<p class="wk-subhead" style="margin-top:0">Review or edit the prefilled prompt before submitting. Binding updates to <code>active</code> only after a successful receipt.</p>' +
        '<div class="wk-form-grid">' +
        '<div class="wk-field"><label for="wd-session">Target Session</label><select id="wd-session">' + dOpts + "</select></div>" +
        '<div class="wk-field"><label for="wd-provider">Provider</label><select id="wd-provider">' +
        '<option value="Claude Code"' + (state.form.dispatchProvider === "Claude Code" ? " selected" : "") + '>Claude Code</option>' +
        '<option value="Codex"' + (state.form.dispatchProvider === "Codex" ? " selected" : "") + '>Codex</option>' +
        '<option value="AGY"' + (state.form.dispatchProvider === "AGY" ? " selected" : "") + ">AGY</option></select></div></div>" +
        '<div class="wk-field"><label for="wd-prompt">Prompt (explicit confirmation required)</label>' +
        '<textarea id="wd-prompt">' + safe(state.form.dispatchPrompt) + "</textarea></div>" +
        '<div class="wk-form-actions"><button type="submit" class="wk-btn primary sm">Confirm &amp; Dispatch</button>' +
        '<button type="button" class="wk-btn sm" data-action="close-panel">Cancel</button></div></form>';
    }
    return "";
  }

  function renderWorkDetail() {
    var ref = state.selectedRef;
    var rec = resolveWorkRecord(ref.kind, ref.key);
    var backBtn = '<div class="wk-local-back"><button type="button" class="wk-btn quiet sm" data-action="back">← Back to Work</button></div>';

    if (!rec && ref.kind === "github_issue") {
      var err = githubError();
      return '<div class="wk-body">' + backBtn +
        '<div class="wk-placeholder" data-testid="degraded-ref-placeholder"><h3>' + safe(shortRefLabel(ref.kind, ref.key)) + "</h3>" +
        '<p class="wk-mono">' + safe(canonicalRef(ref.kind, ref.key)) + "</p>" +
        "<p>" + safe(err ? err.code + ": " + err.message : "External reference unavailable.") + "</p>" +
        '<div class="wk-form-actions" style="margin-top:10px"><button type="button" class="wk-btn sm" data-action="refresh-github">Retry</button>' +
        '<a class="wk-btn sm" href="https://' + safe(ref.key.replace("#", "/issues/")) + '" target="_blank" rel="noopener noreferrer">Open on GitHub ↗</a></div></div></div>';
    }
    if (!rec) return '<div class="wk-body">' + backBtn + '<div class="wk-empty"><h3>Work not found</h3></div></div>';

    var editForm = state.editingWork && rec.capabilities.canEdit
      ? '<form class="wk-form" id="work-edit-form"><h3>Edit Native Work</h3>' +
        '<div class="wk-field"><label for="we-title">Title</label><input id="we-title" type="text" value="' + safe(state.form.title) + '"></div>' +
        '<div class="wk-field"><label for="we-desc">Description</label><textarea id="we-desc">' + safe(state.form.description) + "</textarea></div>" +
        '<div class="wk-form-grid">' +
        '<div class="wk-field"><label for="we-status">Status</label><select id="we-status">' +
        '<option value="open"' + (state.form.status === "open" ? " selected" : "") + '>Open</option>' +
        '<option value="in_progress"' + (state.form.status === "in_progress" ? " selected" : "") + '>In progress</option>' +
        '<option value="done"' + (state.form.status === "done" ? " selected" : "") + ">Done</option></select></div>" +
        '<div class="wk-field"><label for="we-project">Project</label><input id="we-project" type="text" value="' + safe(state.form.project_id) + '"></div></div>' +
        '<div class="wk-form-actions"><button type="submit" class="wk-btn primary sm">Save changes</button>' +
        '<button type="button" class="wk-btn sm" data-action="cancel-edit">Cancel</button></div></form>'
      : "";

    var deleteBox = state.confirmDelete && rec.capabilities.canDelete
      ? '<div class="wk-confirm"><h3>Delete this Native Work?</h3>' +
        "<p>This removes <code>" + safe(canonicalRef(rec.kind, rec.key)) + "</code> and clears its Session bindings. Bound Sessions themselves will keep running.</p>" +
        '<div class="wk-form-actions"><button type="button" class="wk-btn danger sm" data-action="confirm-delete">Delete Work</button>' +
        '<button type="button" class="wk-btn sm" data-action="cancel-delete">Cancel</button></div></div>'
      : "";

    var receiptBanner = state.lastReceipt
      ? '<div class="wk-banner ' + (state.lastReceipt.ok ? "success" : "danger") + '" data-testid="dispatch-receipt"><span>' + safe(state.lastReceipt.text) + "</span>" +
        '<button type="button" class="wk-btn quiet sm" data-action="dismiss-receipt">Dismiss</button></div>'
      : "";

    var assoc = bindingsForWork(rec.kind, rec.key);
    var assocHtml = assoc.length
      ? '<div class="wk-binding-list" data-testid="work-session-list">' + assoc.map(function (b) {
        var s = findSession(b.session_id);
        var rt = s ? s.runtime : "exited";
        return '<article class="wk-binding-card" data-binding-id="' + safe(b.binding_id) + '">' +
          '<div class="wk-binding-info">' +
          '<div class="wk-binding-title"><span class="wk-dot ' + safe(rt) + '"></span><strong>' + safe(b.session_id) + "</strong>" +
          badge(rt, rt === "online" ? "active" : "done") +
          badge(statusLabel(b.relation_state), b.relation_state) + "</div>" +
          '<div class="wk-binding-meta"><span>' + safe(b.agent_id) + "</span><span class=\"wk-mono\">" + safe(b.instance_id) + "</span>" +
          (b.dispatch_meta ? '<span>' + safe(b.dispatch_meta.provider_id) + " · " + safe(b.dispatch_meta.operation_request_id) + "</span>" : "") +
          "</div></div>" +
          '<div class="wk-binding-controls">' +
          '<select aria-label="Relation state for ' + safe(b.session_id) + '" data-action="change-relation" data-binding-id="' + safe(b.binding_id) + '">' +
          '<option value="active"' + (b.relation_state === "active" ? " selected" : "") + '>active</option>' +
          '<option value="queued"' + (b.relation_state === "queued" ? " selected" : "") + '>queued</option>' +
          '<option value="done"' + (b.relation_state === "done" ? " selected" : "") + ">done</option></select>" +
          '<button type="button" class="wk-btn sm" data-action="open-session" data-value="' + safe(b.session_id) + '">Open Session</button>' +
          '<button type="button" class="wk-btn sm danger" data-action="unbind" data-binding-id="' + safe(b.binding_id) + '">Unbind</button></div></article>';
      }).join("") + "</div>"
      : '<div class="wk-empty" style="margin-top:0"><p style="margin-bottom:0">No Sessions bound yet. Bind an existing Session, create a new one, or dispatch to a Coding Agent below.</p></div>';

    var actionsHtml = rec.capabilities.isExternal
      ? '<button type="button" class="wk-btn sm" data-action="refresh-github">Refresh</button>' +
        '<a class="wk-btn sm" href="' + safe(rec.url) + '" target="_blank" rel="noopener noreferrer">Open on GitHub ↗</a>'
      : '<button type="button" class="wk-btn sm" data-action="start-edit">Edit</button>' +
        '<button type="button" class="wk-btn sm danger" data-action="ask-delete">Delete</button>';

    return '<div class="wk-body">' + backBtn +
      '<div class="wk-detail-head"><div>' +
      '<div class="wk-kicker">' + (rec.kind === "native" ? "NESSION · EDITABLE" : "GITHUB ISSUE · READ-ONLY REFERENCE") + "</div>" +
      "<h1>" + safe(rec.kind === "github_issue" ? "#" + rec.number + " " + rec.title : rec.title) + "</h1>" +
      '<div class="wk-row-meta"><span class="wk-mono">' + safe(canonicalRef(rec.kind, rec.key)) + "</span>" +
      badge(statusLabel(rec.status), rec.status) +
      (rec.project_id ? badge(rec.project_id) : "") +
      (rec.labels || []).map(function (l) { return badge(l); }).join("") +
      "</div></div><div class=\"wk-detail-actions\">" + actionsHtml + "</div></div>" +
      editForm + deleteBox + receiptBanner +
      '<section class="wk-section"><div class="wk-section-head"><h2>Description</h2><span class="wk-mono">Updated ' + safe(rec.updated_at) + "</span></div>" +
      '<p class="wk-prose">' + safe(rec.description || "No description provided.") + "</p>" +
      (rec.capabilities.isExternal
        ? '<p class="wk-source-note">Content is owned by GitHub and loaded read-only via <code>nession-github</code>. Nession persists only <code>WorkRef</code> and Session bindings.</p>'
        : "") +
      "</section>" +
      '<section class="wk-section"><div class="wk-section-head"><h2>Associated Sessions (' + assoc.length + ')</h2><span class="wk-mono">M:N · incarnation-pinned</span></div>' +
      assocHtml +
      '<div class="wk-dispatch-bar">' +
      '<button type="button" class="wk-btn sm" data-action="open-panel" data-value="bind">Bind Session</button>' +
      '<button type="button" class="wk-btn sm" data-action="open-panel" data-value="new-session">New Session</button>' +
      '<button type="button" class="wk-btn primary sm" data-action="open-panel" data-value="dispatch">Dispatch to Coding Agent</button>' +
      "</div>" + renderDetailPanelForms(rec) + "</section></div>";
  }

  function renderWorkspaceCapability() {
    if (state.capability !== "work") {
      var isFiles = state.capability === "files";
      return '<div class="wk-body"><div class="wk-kicker">WORKSPACE / ' + (isFiles ? "FILES" : "GIT") + " CAPABILITY</div>" +
        '<h1 class="wk-list-title">' + (isFiles ? "Files" : "Git") + "</h1>" +
        '<p class="wk-subhead">' + (isFiles ? "Files in the current Workspace location." : "Repository context for the current Workspace.") +
        " Switch back to Work via the Workspace Capsule — active source tab and detail selection are preserved.</p>" +
        '<div class="wk-source-note" style="margin-top:20px">Session: ' + safe(state.selectedSession) + " · Repository: " + safe(githubRepo.owner + "/" + githubRepo.repo) + "</div></div>";
    }
    if (state.creatingWork) return renderCreateWorkForm();
    if (state.selectedRef) return renderWorkDetail();

    var tabContent = state.sourceTab === "github"
      ? renderGithubTab()
      : state.sourceTab === "session"
        ? renderCurrentSessionTab()
        : renderNativeTab();

    return '<div class="wk-body">' +
      '<div class="wk-head"><div>' +
      '<div class="wk-kicker">WORKSPACE / WORK</div>' +
      '<h1 class="wk-list-title">Work</h1>' +
      '<p class="wk-subhead">Source-isolated Work lists with pure-reference external links and M:N Session bindings.</p>' +
      "</div></div>" +
      renderSourceTabs() + tabContent + "</div>";
  }

  function renderTerminalSurface() {
    var cur = findSession(state.selectedSession);
    var activeWorks = bindingsForSession(state.selectedSession).filter(function (b) { return b.relation_state === "active"; });
    return '<section class="wk-terminal" data-testid="terminal-surface">' +
      '<div class="wk-terminal-output">' +
      "<p>~/workspace/nession $ # session " + safe(state.selectedSession) + " (" + safe(cur ? cur.runtime : "online") + ")</p>" +
      (activeWorks.length ? "<p># active work: " + safe(activeWorks.map(function (b) { return canonicalRef(b.work_ref_kind, b.work_ref_key); }).join(", ")) + "</p>" : "<p># no active work bound</p>") +
      "<p>~/workspace/nession $ ▌</p></div>" +
      '<div class="wk-terminal-dock">' +
      (state.terminalContext
        ? '<div class="wk-terminal-context"><strong>Contextual capabilities</strong>' +
          '<button type="button" class="wk-btn sm" data-action="capability" data-value="work">▣ Work</button></div>'
        : "") +
      '<div class="wk-terminal-conversation">' +
      '<button type="button" class="wk-plus-btn" data-action="terminal-context" aria-label="Open capabilities">＋</button>' +
      "<span>Ask Nession…</span><span class=\"wk-terminal-send\">↑</span></div>" +
      '<button type="button" class="wk-terminal-destination" data-action="open-workspace" aria-label="Open Workspace">▣</button>' +
      "</div></section>";
  }

  function renderWorkspaceDock() {
    if (state.surface !== "workspace") return "";
    var entries = [["files", "Files", "▤"], ["git", "Git", "⑂"], ["work", "Work", "▣"]];
    return '<footer class="wk-dock-zone"><div class="wk-dock-pair">' +
      (!state.mobile ? '<button class="wk-terminal-link" type="button" data-action="terminal" aria-label="Open Terminal">↩</button>' : "") +
      '<nav class="wk-capability-capsule" aria-label="Workspace capabilities">' + entries.map(function (e) {
        return '<button type="button" class="wk-capability-entry" data-action="capability" data-value="' + e[0] + '" aria-current="' + (state.capability === e[0] ? "page" : "false") + '">' +
          '<span aria-hidden="true">' + e[2] + "</span><span>" + e[1] + "</span></button>";
      }).join("") + "</nav></div></footer>";
  }

  function render(keepScroll) {
    var prevScroll = keepScroll && product.querySelector ? (product.querySelector(".wk-surface") || {}).scrollTop || 0 : 0;
    product.classList.toggle("is-mobile", state.mobile);

    var mainHtml = state.surface === "terminal"
      ? renderTerminalSurface()
      : '<div class="wk-shell" data-testid="workspace-shell">' +
        renderAppHeader() +
        '<div class="wk-surface" data-testid="workspace-tool-content">' + renderWorkspaceCapability() + "</div>" +
        renderWorkspaceDock() + "</div>";

    var toastHtml = state.toast ? '<div class="wk-toast" role="status">' + safe(state.toast) + "</div>" : "";

    if (state.mobile) {
      product.innerHTML = mainHtml + toastHtml;
    } else {
      product.innerHTML = '<div class="wk-web-layout" data-testid="web-layout">' +
        renderSidebar() +
        '<main class="wk-web-main" data-testid="shell-main">' + mainHtml + "</main></div>" + toastHtml;
    }

    if (keepScroll && product.querySelector) {
      var surf = product.querySelector(".wk-surface");
      if (surf) surf.scrollTop = prevScroll;
    }
  }

  function applyAction(name, value, el) {
    state.toast = "";
    if (name === "sidebar-collapse") { state.sidebarCollapsed = true; return render(true); }
    if (name === "sidebar-expand") { state.sidebarCollapsed = false; return render(true); }
    if (name === "select-session") {
      state.selectedSession = value;
      state.lastReceipt = null;
      return render(false);
    }
    if (name === "open-session") {
      state.selectedSession = value;
      state.surface = "terminal";
      state.terminalContext = false;
      return render(false);
    }
    if (name === "terminal") { state.surface = "terminal"; return render(false); }
    if (name === "terminal-context") { state.terminalContext = !state.terminalContext; return render(true); }
    if (name === "open-workspace") { state.surface = "workspace"; state.terminalContext = false; return render(false); }
    if (name === "capability") {
      if (["files", "git", "work"].indexOf(value) < 0) return;
      state.capability = value;
      state.surface = "workspace";
      state.terminalContext = false;
      return render(false);
    }
    if (name === "source-tab") {
      if (["nession", "github", "session"].indexOf(value) < 0) return;
      state.sourceTab = value;
      state.selectedRef = null;
      state.creatingWork = false;
      state.editingWork = false;
      state.confirmDelete = false;
      state.panelMode = null;
      state.lastReceipt = null;
      return render(false);
    }
    if (name === "native-filter") { state.nativeFilter = value; return render(false); }
    if (name === "refresh-github") {
      state.toast = isGithubReadable() ? "GitHub Issues refreshed (read-only live fetch mock)." : "GitHub source still unavailable: " + githubError().code;
      return render(true);
    }
    if (name === "open-create") {
      state.creatingWork = true;
      state.selectedRef = null;
      state.panelMode = null;
      state.form.title = "";
      state.form.description = "";
      state.form.status = "open";
      state.form.project_id = "";
      return render(false);
    }
    if (name === "open-work") {
      var k = el.getAttribute("data-kind");
      var key = el.getAttribute("data-key");
      state.selectedRef = { kind: k, key: key };
      state.creatingWork = false;
      state.editingWork = false;
      state.confirmDelete = false;
      state.panelMode = null;
      state.lastReceipt = null;
      return render(false);
    }
    if (name === "back") {
      if (state.capability === "work" && (state.creatingWork || state.selectedRef)) {
        state.creatingWork = false;
        state.selectedRef = null;
        state.editingWork = false;
        state.confirmDelete = false;
        state.panelMode = null;
        state.lastReceipt = null;
        return render(false);
      }
      state.surface = "terminal";
      return render(false);
    }
    if (name === "start-edit" && state.selectedRef && state.selectedRef.kind === "native") {
      var nw = findNative(state.selectedRef.key);
      if (!nw) return;
      state.editingWork = true;
      state.confirmDelete = false;
      state.form.title = nw.title;
      state.form.description = nw.description;
      state.form.status = nw.status;
      state.form.project_id = nw.project_id;
      return render(true);
    }
    if (name === "cancel-edit") { state.editingWork = false; return render(true); }
    if (name === "ask-delete") { state.confirmDelete = true; state.editingWork = false; return render(true); }
    if (name === "cancel-delete") { state.confirmDelete = false; return render(true); }
    if (name === "confirm-delete" && state.selectedRef && state.selectedRef.kind === "native") {
      var delKey = state.selectedRef.key;
      nativeWorks = nativeWorks.filter(function (w) { return w.work_id !== delKey; });
      bindings = bindings.filter(function (b) { return !(b.work_ref_kind === "native" && b.work_ref_key === delKey); });
      state.selectedRef = null;
      state.confirmDelete = false;
      state.toast = "Deleted native:" + delKey + " and cleared its bindings. Sessions remain running.";
      return render(false);
    }
    if (name === "open-panel" && state.selectedRef) {
      state.panelMode = state.panelMode === value ? null : value;
      if (state.panelMode === "dispatch") {
        var rec = resolveWorkRecord(state.selectedRef.kind, state.selectedRef.key);
        state.form.dispatchSession = state.selectedSession;
        state.form.dispatchPrompt = rec ? buildPrefilledPrompt(rec) : "";
      }
      if (state.panelMode === "bind") {
        state.form.bindSession = sessions[0] ? sessions[0].session_id : "";
      }
      if (state.panelMode === "new-session") {
        state.form.newSessionName = state.selectedRef.kind === "github_issue"
          ? "issue-" + state.selectedRef.key.split("#")[1]
          : state.selectedRef.key;
      }
      return render(true);
    }
    if (name === "close-panel") { state.panelMode = null; return render(true); }
    if (name === "dismiss-receipt") { state.lastReceipt = null; return render(true); }
    if (name === "unbind") {
      var bid = el.getAttribute("data-binding-id");
      bindings = bindings.filter(function (b) { return b.binding_id !== bid; });
      state.toast = "Session unbound. Work and Session remain intact.";
      return render(true);
    }
  }

  product.addEventListener("click", function (event) {
    var btn = event.target.closest("[data-action]");
    if (!btn || !product.contains(btn)) return;
    if (btn.tagName === "SELECT") return;
    applyAction(btn.getAttribute("data-action"), btn.getAttribute("data-value"), btn);
  });

  product.addEventListener("change", function (event) {
    var t = event.target;
    if (t.getAttribute && t.getAttribute("data-action") === "change-relation") {
      var bid = t.getAttribute("data-binding-id");
      var row = bindings.find(function (b) { return b.binding_id === bid; });
      if (row) {
        row.relation_state = t.value;
        state.toast = "Binding relation updated to " + t.value + " (external issue unchanged).";
        render(true);
      }
      return;
    }
    if (t.id === "wf-status" || t.id === "we-status") state.form.status = t.value;
    if (t.id === "wb-session") state.form.bindSession = t.value;
    if (t.id === "wb-state") state.form.bindState = t.value;
    if (t.id === "wns-agent") state.form.newSessionAgent = t.value;
    if (t.id === "wd-session") state.form.dispatchSession = t.value;
    if (t.id === "wd-provider") state.form.dispatchProvider = t.value;
  });

  product.addEventListener("input", function (event) {
    var t = event.target;
    if (t.id === "wf-title" || t.id === "we-title") state.form.title = t.value;
    if (t.id === "wf-desc" || t.id === "we-desc") state.form.description = t.value;
    if (t.id === "wf-project" || t.id === "we-project") state.form.project_id = t.value;
    if (t.id === "wns-name") state.form.newSessionName = t.value;
    if (t.id === "wd-prompt") state.form.dispatchPrompt = t.value;
  });

  product.addEventListener("submit", function (event) {
    var id = event.target.id;
    if (id === "work-create-form") {
      event.preventDefault();
      var title = state.form.title.trim();
      if (!title) { state.toast = "Title is required."; return render(true); }
      var wid = "work-" + nextWorkSeq++;
      nativeWorks.unshift({
        work_id: wid,
        title: title,
        description: state.form.description.trim(),
        status: state.form.status,
        project_id: state.form.project_id.trim(),
        updated_at: "2026-12-29 now"
      });
      state.creatingWork = false;
      state.sourceTab = "nession";
      state.selectedRef = { kind: "native", key: wid };
      state.toast = "Created native:" + wid;
      return render(false);
    }
    if (id === "work-edit-form" && state.selectedRef && state.selectedRef.kind === "native") {
      event.preventDefault();
      var nt = state.form.title.trim();
      if (!nt) { state.toast = "Title is required."; return render(true); }
      var nw = findNative(state.selectedRef.key);
      if (nw) {
        nw.title = nt;
        nw.description = state.form.description.trim();
        nw.status = state.form.status;
        nw.project_id = state.form.project_id.trim();
        nw.updated_at = "2026-12-29 now";
      }
      state.editingWork = false;
      state.toast = "Saved changes to native:" + state.selectedRef.key;
      return render(true);
    }
    if (id === "work-bind-form" && state.selectedRef) {
      event.preventDefault();
      var sObj = findSession(state.form.bindSession);
      if (!sObj) return;
      var res = addOrUpdateBinding(state.selectedRef.kind, state.selectedRef.key, sObj, state.form.bindState, null);
      if (!res.ok && res.duplicate) {
        state.toast = "Duplicate binding refused: " + sObj.session_id + " (" + sObj.instance_id + ") is already bound.";
        return render(true);
      }
      state.panelMode = null;
      state.toast = "Bound " + sObj.session_id + " as " + state.form.bindState + ".";
      return render(true);
    }
    if (id === "work-new-session-form" && state.selectedRef) {
      event.preventDefault();
      var sName = state.form.newSessionName.trim();
      if (!sName) { state.toast = "Session name is required."; return render(true); }
      if (findSession(sName)) { state.toast = "Session name already exists."; return render(true); }
      var created = {
        agent_id: state.form.newSessionAgent,
        session_id: sName,
        instance_id: "inst_new_" + String(nextSessionSeq++).padStart(2, "0"),
        runtime: "online",
        cwd: "~/workspace/nession"
      };
      sessions.push(created);
      addOrUpdateBinding(state.selectedRef.kind, state.selectedRef.key, created, "active", null);
      state.panelMode = null;
      state.toast = "Created Session " + sName + " and auto-bound as active.";
      return render(true);
    }
    if (id === "work-dispatch-form" && state.selectedRef) {
      event.preventDefault();
      var target = findSession(state.form.dispatchSession);
      if (!target) return;
      if (!state.form.dispatchPrompt.trim()) {
        state.toast = "Prompt cannot be empty.";
        return render(true);
      }
      if (state.fixture === "agent-busy") {
        state.lastReceipt = {
          ok: false,
          text: "Refused (Coding Agent busy): " + state.form.dispatchProvider + " on " + target.session_id + " did not accept dispatch. No binding was created or modified."
        };
        state.toast = "Dispatch refused — no binding changed.";
        return render(true);
      }
      var reqId = "req_mock_" + String(nextReqSeq++).padStart(3, "0");
      var meta = {
        provider_id: state.form.dispatchProvider,
        operation_request_id: reqId,
        dispatched_at: "now"
      };
      addOrUpdateBinding(state.selectedRef.kind, state.selectedRef.key, target, "active", meta);
      state.panelMode = null;
      state.lastReceipt = {
        ok: true,
        text: "Accepted (" + reqId + "): " + state.form.dispatchProvider + " dispatched to " + target.session_id + ". Binding updated to active."
      };
      state.toast = "Dispatch accepted — bound as active.";
      return render(true);
    }
  });

  var fixtureBtns = page.querySelectorAll("[data-fixture]");
  for (var i = 0; i < fixtureBtns.length; i++) {
    fixtureBtns[i].addEventListener("click", function () {
      state.fixture = this.getAttribute("data-fixture");
      state.lastReceipt = null;
      for (var j = 0; j < fixtureBtns.length; j++) {
        fixtureBtns[j].setAttribute("aria-pressed", String(fixtureBtns[j] === this));
      }
      render(true);
    });
  }

  page.addEventListener("np:resize", function (event) {
    var width = Number(event.detail && event.detail.width);
    if (!Number.isFinite(width)) return;
    state.mobile = width <= 600;
    render(true);
  });

  var deviceEl = page.querySelector("[data-np-device]");
  var initWidth = deviceEl ? Number((deviceEl.style.getPropertyValue("--np-device-width") || "1180").replace("px", "")) : 1180;
  state.mobile = initWidth <= 600;
  render(false);
})();
