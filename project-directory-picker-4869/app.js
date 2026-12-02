/* #4869 prototype — mock-only Agent directory discovery.
   No network, no filesystem, no persistence. The product area is driven by
   synthetic per-Agent trees; the request inspector and fixtures live outside
   the product surface. */
(() => {
  'use strict';

  const REVIEW_DEBUG = true;
  const AUTCOMPLETE_DEBOUNCE_MS = 270;
  const SUGGESTION_LIMIT = 8;
  const BROWSE_LIMIT = 60;
  const ROOT_PATH = '/Users/nathan';

  const ICON_FOLDER = '<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/></svg>';
  const ICON_CHEVRON = '<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="m15 18-6-6 6-6"/></svg>';
  const ICON_CLOSE = '<svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" aria-hidden="true"><path d="m7 7 10 10M17 7 7 17"/></svg>';
  const ICON_TRASH = '<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M3 6h18M8 6V4h8v2M6 6l1 14h10l1-14"/></svg>';

  const BASE_TREES = {
    macbook: {
      dirs: [
        '/', '/Users', '/Users/nathan', '/Users/nathan/code', '/Users/nathan/Documents',
        '/Users/nathan/code/nession', '/Users/nathan/code/nession/web',
        '/Users/nathan/code/nession/crates', '/Users/nathan/code/nession/docs',
        '/Users/nathan/code/notes', '/Users/nathan/code/archive',
        '/Users/nathan/code/empty-folder', '/Users/nathan/Documents/taxes',
        '/Users/nathan/.config', '/Users/nathan/.config/nession',
      ],
      files: [
        '/Users/nathan/code/README.md', '/Users/nathan/code/notes/today.md',
        '/Users/nathan/code/nession/README.md', '/Users/nathan/Documents/identity.pdf',
      ],
      denied: ['/Users/nathan/restricted', '/root/private'],
    },
    'devbox-01': {
      dirs: [
        '/', '/Users', '/Users/nathan', '/Users/nathan/code', '/Users/nathan/code/infra',
        '/Users/nathan/code/sandbox', '/Users/nathan/code/empty-folder',
        '/Users/nathan/code/infra/terraform', '/Users/nathan/code/infra/k8s',
        '/srv', '/srv/nession',
      ],
      files: [
        '/Users/nathan/code/NOTES.md', '/Users/nathan/code/infra/README.md',
        '/srv/nession/deploy.yaml',
      ],
      denied: ['/Users/nathan/restricted', '/root/private'],
    },
    'legacy-node': {
      dirs: ['/', '/srv', '/srv/legacy'],
      files: [],
      denied: [],
    },
  };

  const AGENT_INFO = {
    macbook: { label: 'MacBook', hostname: 'macbook', status: 'online', delay: 260, unsupported: false },
    'devbox-01': { label: 'Devbox 01', hostname: 'devbox-01', status: 'online', delay: 240, unsupported: false },
    'legacy-node': { label: 'Legacy Node', hostname: 'legacy-node', status: 'online', delay: 240, unsupported: true },
  };

  const state = {
    view: 'web',
    scenario: 'default',
    rowSeq: 1,
    agents: structuredClone(AGENT_INFO),
    rows: [],
    browse: null,
    toast: null,
    connectionRevision: 1,
    inspector: [],
  };
  state.rows = [makeRow('macbook', '/Users/nathan/code/', { agentId: 'macbook', path: '/Users/nathan/code/' })];

  const autocompleteCache = new Map();
  let toastTimer = null;

  function makeRow(agentId, path, baseline) {
    return {
      id: 'loc-' + state.rowSeq++,
      agentId,
      path,
      baseline: baseline || null,
      seq: 0,
      verification: { status: 'idle', kind: null, message: '', forAgent: null, forPath: null },
      suggestions: { open: false, loading: false, items: [], index: 0, error: null, more: 0, parent: '' },
    };
  }

  function isBaselineUnchanged(row) {
    return Boolean(row.baseline) &&
      row.baseline.agentId === row.agentId &&
      normalizeDir(row.baseline.path) === normalizeDir(row.path);
  }

  function clone(value) {
    return JSON.parse(JSON.stringify(value));
  }

  function escapeHtml(value) {
    return String(value == null ? '' : value).replace(/[&<>"']/g, (ch) =>
      ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[ch]));
  }

  function treeFor(agentId) {
    return clone(BASE_TREES[agentId] || BASE_TREES.macbook);
  }

  function isRoot(path) {
    return path === '/' || /^[A-Za-z]:[\\/]$/.test(path);
  }

  function normalizeDir(path) {
    const value = String(path || '').trim();
    if (value === '') return '';
    if (value === '/') return '/';
    if (/^[A-Za-z]:[\\/]$/.test(value)) return value;
    return value.replace(/[\\/]+$/, '');
  }

  function parentOf(path) {
    const value = normalizeDir(path);
    if (value === '' || value === '/') return '';
    if (/^[A-Za-z]:[\\/]$/.test(value)) return '';
    const slash = Math.max(value.lastIndexOf('/'), value.lastIndexOf('\\'));
    if (slash < 0) return '';
    if (slash === 0) return '/';
    if (slash === 2 && /^[A-Za-z]:[\\/]/.test(value)) return value.slice(0, 3);
    return value.slice(0, slash);
  }

  function baseName(path) {
    const value = normalizeDir(path);
    if (value === '' || value === '/') return '/';
    return value.slice(Math.max(value.lastIndexOf('/'), value.lastIndexOf('\\')) + 1);
  }

  function breadcrumbOf(path) {
    const value = normalizeDir(path);
    if (value === '') return [];
    const parts = value.split(/[\\/]+/).filter(Boolean);
    const segments = [];
    let current = '';
    for (const part of parts) {
      current += '/' + part;
      segments.push({ label: part, path: current });
    }
    return segments;
  }

  function completionOf(path) {
    const value = String(path || '');
    if (value === '') return null;
    const slash = Math.max(value.lastIndexOf('/'), value.lastIndexOf('\\'));
    if (slash < 0) return null;
    if (slash === 0) {
      return { parent: '/', prefix: value.slice(1) };
    }
    const parent = value.slice(0, slash);
    const prefix = value.slice(slash + 1);
    return { parent: parent === '' ? '/' : parent, prefix };
  }

  function isAbsolutePath(path) {
    return path.startsWith('/') || /^[A-Za-z]:[\\/]/.test(path);
  }

  function agentStatus(agentId) {
    const agent = state.agents[agentId];
    return agent ? agent.status : 'unknown';
  }

  function agentUnsupported(agentId) {
    const agent = state.agents[agentId];
    return Boolean(agent && agent.unsupported);
  }

  function agentDelay(agentId) {
    const agent = state.agents[agentId];
    return agent ? agent.delay : 200;
  }

  function immediateChildren(agentId, path) {
    const tree = treeFor(agentId);
    const normalized = normalizeDir(path) || '/';
    const dirs = tree.dirs.filter((dir) => parentOf(dir) === normalized && dir !== normalized);
    const files = tree.files.filter((file) => parentOf(file) === normalized);
    return {
      dirs: [...new Set(dirs)].sort((a, b) => baseName(a).localeCompare(baseName(b), undefined, { sensitivity: 'base' })),
      files: [...new Set(files)].sort((a, b) => baseName(a).localeCompare(baseName(b), undefined, { sensitivity: 'base' })),
      denied: normalized === '/Users/nathan/restricted' || normalized === '/root/private',
    };
  }

  function listDirectories(agentId, path) {
    const requested = normalizeDir(path);
    const status = agentStatus(agentId);
    if (!state.agents[agentId]) {
      return Promise.resolve({ ok: false, kind: 'unknown_agent', message: 'This Agent is not registered.' });
    }
    if (status !== 'online') {
      return Promise.resolve({ ok: false, kind: 'offline', message: 'The Agent is offline; the directory cannot be observed.' });
    }
    if (agentUnsupported(agentId)) {
      return Promise.resolve({ ok: false, kind: 'unsupported', message: 'This Agent does not expose a directory listing capability.' });
    }
    const tree = treeFor(agentId);
    const canonical = requested === '' ? ROOT_PATH : requested;
    if (tree.denied.includes(canonical)) {
      return delayed(agentId, { ok: false, kind: 'permission_denied', message: 'The Agent cannot read this directory.' });
    }
    if (tree.files.includes(canonical)) {
      return delayed(agentId, { ok: false, kind: 'not_a_directory', message: 'This path is a regular file, not a directory.' });
    }
    if (!tree.dirs.includes(canonical) && canonical !== '/') {
      return delayed(agentId, { ok: false, kind: 'not_found', message: 'The directory does not exist on this Agent.' });
    }
    const children = immediateChildren(agentId, canonical);
    const entries = [
      ...children.dirs.map((dir) => ({ name: baseName(dir), path: dir, is_dir: true })),
      ...children.files.map((file) => ({ name: baseName(file), path: file, is_dir: false })),
    ];
    return delayed(agentId, {
      ok: true,
      root: ROOT_PATH,
      path: canonical,
      entries,
      dirs: children.dirs,
      files: children.files,
      encrypted: false,
    });
  }

  function delayed(agentId, value) {
    return new Promise((resolve) => setTimeout(() => resolve(value), agentDelay(agentId)));
  }

  function recordRequest(agentId, path, outcome, extra) {
    if (!REVIEW_DEBUG) return;
    state.inspector.unshift({
      at: new Date().toLocaleTimeString(),
      agent: agentId,
      path,
      outcome,
      ...extra,
    });
    state.inspector = state.inspector.slice(0, 12);
    renderInspector();
  }

  function findRow(rowId) {
    return state.rows.find((row) => row.id === rowId) || null;
  }

  function setVerification(row, verification) {
    row.verification = {
      status: verification.status,
      kind: verification.kind || null,
      message: verification.message || '',
      forAgent: verification.forAgent || null,
      forPath: verification.forPath || null,
    };
  }

  function invalidateRow(row) {
    row.seq += 1;
    row.suggestions = { open: false, loading: false, items: [], index: 0, error: null, more: 0, parent: '' };
    setVerification(row, { status: 'idle' });
  }

  function verificationIsCurrent(row) {
    return row.verification.forAgent === row.agentId &&
      row.verification.forPath === normalizeDir(row.path) &&
      (row.verification.status === 'verified' || row.verification.status === 'invalid' ||
        row.verification.status === 'unverified');
  }

  async function verifyRow(rowId, { quiet = false } = {}) {
    const row = findRow(rowId);
    if (!row) return null;
    const path = normalizeDir(row.path);
    if (path === '') {
      setVerification(row, { status: 'idle' });
      render();
      return row.verification;
    }
    const agentId = row.agentId;
    const seq = ++row.seq;
    const status = agentStatus(agentId);
    if (!row.path.trim().startsWith('/') && !/^[A-Za-z]:[\\/]/.test(row.path.trim())) {
      setVerification(row, {
        status: 'invalid', kind: 'not_absolute',
        message: 'Enter an absolute directory path.', forAgent: agentId, forPath: path,
      });
      render();
      return row.verification;
    }
    if (status !== 'online') {
      setVerification(row, {
        status: 'unverified', kind: 'offline',
        message: 'Agent offline — the declaration can be saved as unverified.',
        forAgent: agentId, forPath: path,
      });
      render();
      return row.verification;
    }
    if (agentUnsupported(agentId)) {
      setVerification(row, {
        status: 'unverified', kind: 'unsupported',
        message: 'Directory listing is unsupported on this Agent — manual declaration remains possible.',
        forAgent: agentId, forPath: path,
      });
      render();
      return row.verification;
    }
    if (!quiet) {
      setVerification(row, {
        status: 'checking', kind: null,
        message: 'Checking the selected Agent…', forAgent: agentId, forPath: path,
      });
      render();
    }
    const result = await listDirectories(agentId, path);
    if (findRow(rowId) !== row || row.seq !== seq || row.agentId !== agentId || normalizeDir(row.path) !== path) {
      recordRequest(agentId, path, 'stale-reply-ignored', { row: row.id });
      return null;
    }
    if (result.ok) {
      setVerification(row, {
        status: 'verified', kind: null,
        message: 'Verified directory on ' + state.agents[agentId].label + '.',
        forAgent: agentId, forPath: path,
      });
      recordRequest(agentId, path, 'verified', { row: row.id });
    } else if (result.kind === 'not_found' || result.kind === 'not_a_directory' || result.kind === 'permission_denied') {
      if (isBaselineUnchanged(row)) {
        // The declaration predates this picker run and is unchanged. An
        // unreadable directory is reported, but editing/deleting stays
        // possible: the Project is a declaration, not ownership proof.
        setVerification(row, {
          status: 'unverified', kind: result.kind,
          message: 'Unchanged existing declaration — ' + result.message + ' It can still be saved or removed.',
          forAgent: agentId, forPath: path,
        });
        recordRequest(agentId, path, result.kind + '-unchanged-baseline', { row: row.id });
      } else {
        setVerification(row, {
          status: 'invalid', kind: result.kind,
          message: result.message, forAgent: agentId, forPath: path,
        });
        recordRequest(agentId, path, result.kind, { row: row.id });
      }
    } else {
      setVerification(row, {
        status: 'unverified', kind: result.kind,
        message: result.message + ' The declaration can be saved as unverified.',
        forAgent: agentId, forPath: path,
      });
      recordRequest(agentId, path, result.kind, { row: row.id });
    }
    render();
    return row.verification;
  }

  function cacheKey(agentId, parent) {
    return state.connectionRevision + '|' + agentId + '|' + normalizeDir(parent);
  }

  function rememberListing(agentId, parent, listing) {
    const key = cacheKey(agentId, parent);
    autocompleteCache.set(key, listing);
    if (autocompleteCache.size > 16) {
      const oldest = autocompleteCache.keys().next().value;
      autocompleteCache.delete(oldest);
    }
  }

  async function suggestFor(rowId, { force = false } = {}) {
    const row = findRow(rowId);
    if (!row) return;
    const completion = completionOf(row.path);
    if (!completion) {
      row.suggestions.open = false;
      render();
      return;
    }
    const agentId = row.agentId;
    if (agentStatus(agentId) !== 'online' || agentUnsupported(agentId)) {
      row.suggestions.open = false;
      render();
      return;
    }
    const seq = ++row.seq;
    const parent = completion.parent;
    const prefix = completion.prefix;
    row.suggestions = { open: true, loading: true, items: [], index: 0, error: null, more: 0, parent };
    render();

    let listing = forcelessCache(parent, agentId, force);
    if (!listing) {
      listing = await listDirectories(agentId, parent);
      if (listing.ok) rememberListing(agentId, parent, listing);
    }
    if (findRow(rowId) !== row || row.seq !== seq || row.agentId !== agentId) {
      recordRequest(agentId, parent, 'stale-candidates-ignored', { row: row.id });
      return;
    }
    const current = completionOf(row.path);
    if (!current || normalizeDir(current.parent) !== normalizeDir(parent) || current.prefix !== prefix) {
      recordRequest(agentId, parent, 'stale-candidates-ignored', { row: row.id });
      return;
    }
    if (!listing.ok) {
      row.suggestions = {
        open: true, loading: false, items: [], index: 0,
        error: listing.kind === 'permission_denied'
          ? 'This directory cannot be listed.'
          : listing.message,
        more: 0, parent,
      };
      recordRequest(agentId, parent, listing.kind, { row: row.id, phase: 'autocomplete' });
      render();
      return;
    }
    const needle = prefix.toLowerCase();
    const matches = listing.dirs
      .filter((dir) => baseName(dir).toLowerCase().startsWith(needle))
      .sort((a, b) => baseName(a).localeCompare(baseName(b), undefined, { sensitivity: 'base' }));
    const items = matches.slice(0, SUGGESTION_LIMIT);
    row.suggestions = {
      open: true,
      loading: false,
      items,
      index: items.length ? 0 : -1,
      error: null,
      more: Math.max(0, matches.length - items.length),
      parent,
    };
    recordRequest(agentId, parent, 'candidates', {
      row: row.id,
      phase: 'autocomplete',
      count: matches.length,
    });
    render();
  }

  function forcelessCache(parent, agentId, force) {
    if (force) {
      autocompleteCache.delete(cacheKey(agentId, parent));
      return null;
    }
    return autocompleteCache.get(cacheKey(agentId, parent)) || null;
  }

  let suggestTimer = null;
  function scheduleSuggest(rowId) {
    clearTimeout(suggestTimer);
    suggestTimer = setTimeout(() => void suggestFor(rowId), AUTCOMPLETE_DEBOUNCE_MS);
  }

  function chooseSuggestion(rowId, item) {
    const row = findRow(rowId);
    if (!row) return;
    row.path = typeof item === 'string' ? item : item.path;
    row.suggestions.open = false;
    row.suggestions.items = [];
    row.suggestions.index = -1;
    render();
    void verifyRow(rowId);
  }

  function moveSuggestion(rowId, delta) {
    const row = findRow(rowId);
    if (!row || !row.suggestions.open || !row.suggestions.items.length) return;
    const count = row.suggestions.items.length;
    row.suggestions.index = (row.suggestions.index + delta + count) % count;
    render();
    const active = document.querySelector('[data-suggestion-selected="true"]');
    active?.scrollIntoView({ block: 'nearest' });
  }

  function acceptSuggestion(rowId) {
    const row = findRow(rowId);
    if (!row || !row.suggestions.open || row.suggestions.index < 0) return false;
    const item = row.suggestions.items[row.suggestions.index];
    if (!item) return false;
    chooseSuggestion(rowId, item);
    return true;
  }

  function changeAgent(rowId, agentId) {
    const row = findRow(rowId);
    if (!row || !state.agents[agentId]) return;
    row.agentId = agentId;
    // Keep the text as editable truth, but discard every earlier candidate and
    // verification: they belonged to a different Agent.
    invalidateRow(row);
    render();
    if (row.path.trim()) {
      void verifyRow(rowId);
    }
  }

  async function openBrowse(rowId) {
    const row = findRow(rowId);
    if (!row) return;
    const requested = normalizeDir(row.path) || ROOT_PATH;
    const agentId = row.agentId;
    const browse = {
      open: true,
      rowId,
      agentId,
      current: requested,
      requested,
      rows: [],
      files: [],
      loading: true,
      error: null,
      errorKind: null,
      notice: '',
      seq: 1,
      more: 0,
    };
    state.browse = browse;
    render();
    await loadBrowseFrom(requested, { allowAncestor: true });
  }

  async function loadBrowseFrom(path, { allowAncestor = false } = {}) {
    const browse = state.browse;
    if (!browse) return;
    const seq = ++browse.seq;
    const agentId = browse.agentId;
    browse.loading = true;
    browse.error = null;
    browse.errorKind = null;
    browse.notice = '';
    render();
    let candidate = normalizeDir(path) || ROOT_PATH;
    let firstFailure = null;
    for (let depth = 0; depth < 12; depth += 1) {
      const result = await listDirectories(agentId, candidate);
      if (!state.browse || state.browse !== browse || browse.seq !== seq) {
        recordRequest(agentId, candidate, 'stale-browse-ignored', {});
        return;
      }
      if (result.ok) {
        browse.current = result.path;
        browse.rows = result.dirs;
        browse.files = result.files;
        browse.loading = false;
        browse.more = Math.max(0, result.dirs.length - BROWSE_LIMIT);
        if (firstFailure) {
          browse.notice = 'Opened at the nearest readable parent (' + baseName(result.path) + '). ' +
            (firstFailure.kind === 'not_a_directory'
              ? 'The declared path is a file.'
              : firstFailure.kind === 'permission_denied'
                ? 'The declared directory is not readable.'
                : 'The declared directory does not exist.');
        }
        recordRequest(agentId, result.path, 'browse-listed', { count: result.dirs.length });
        render();
        return;
      }
      if (!allowAncestor || result.kind === 'offline' || result.kind === 'unsupported' ||
          result.kind === 'unknown_agent') {
        browse.loading = false;
        browse.error = result.message;
        browse.errorKind = result.kind;
        recordRequest(agentId, candidate, result.kind, { phase: 'browse' });
        render();
        return;
      }
      firstFailure = firstFailure || result;
      const parent = parentOf(candidate);
      if (!parent || parent === candidate) {
        browse.loading = false;
        browse.error = result.message;
        browse.errorKind = result.kind;
        recordRequest(agentId, candidate, result.kind, { phase: 'browse' });
        render();
        return;
      }
      candidate = parent;
    }
  }

  function browseNavigate(path) {
    if (!state.browse) return;
    void loadBrowseFrom(path);
  }

  function confirmBrowse() {
    const browse = state.browse;
    if (!browse || browse.loading || browse.error) return;
    const row = findRow(browse.rowId);
    if (!row) {
      state.browse = null;
      render();
      return;
    }
    row.path = browse.current;
    row.suggestions.open = false;
    state.browse = null;
    render();
    void verifyRow(row.id);
  }

  function cancelBrowse() {
    state.browse = null;
    render();
  }

  async function save() {
    const name = document.querySelector('#project-name')?.value ?? 'Nession';
    for (const row of state.rows) {
      if (!row.path.trim()) {
        showToast('Each Existing Location needs a directory.', true);
        return;
      }
      if (!isAbsolutePath(row.path.trim())) {
        showToast('Existing Location directories must be absolute.', true);
        return;
      }
      if (!verificationIsCurrent(row)) {
        await verifyRow(row.id, { quiet: true });
      }
      if (row.verification.status === 'invalid') {
        showToast('Fix ' + (row.verification.kind === 'not_found'
          ? 'a missing directory'
          : row.verification.kind === 'not_a_directory'
            ? 'a path that is a file'
            : row.verification.kind === 'permission_denied'
              ? 'a directory the Agent cannot read'
              : 'an invalid directory') + ' before saving.', true);
        return;
      }
    }
    const unverified = state.rows.filter((row) => row.verification.status === 'unverified');
    showToast(unverified.length
      ? 'Saved “' + name + '” with ' + unverified.length + ' unverified Existing Location.'
      : 'Saved “' + name + '”. The Project declaration is stored; the directory is not owned.');
  }

  function showToast(message, error = false) {
    state.toast = { message, error };
    render();
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => {
      state.toast = null;
      render();
    }, 9000);
  }

  function renderInspector() {
    const node = document.getElementById('inspector');
    if (!node) return;
    node.textContent = state.inspector.length
      ? state.inspector.map((item) =>
          item.at + '  ' + item.agent + '  ' + item.path + '  → ' + item.outcome +
          (item.count != null ? ' (' + item.count + ')' : '') +
          (item.row ? ' [' + item.row + ']' : '')).join('\n')
      : 'No request yet.';
  }

  function statusMarkup(row) {
    const verification = row.verification;
    const tone = verification.status === 'verified' ? 'ok'
      : verification.status === 'invalid' ? 'invalid'
      : verification.status === 'unverified' ? 'warn'
      : verification.status === 'checking' ? 'checking' : 'muted';
    let message = verification.message;
    if (verification.status === 'idle') {
      message = row.path.trim() ? 'Not checked yet. Leave the field or save to validate.' : '';
    } else if (verification.status === 'checking') {
      message = 'Checking the selected Agent…';
    }
    return '<p class="pd-status" id="status-' + row.id + '" data-tone="' + tone + '" data-testid="location-status" ' +
      'data-status="' + verification.status + '" data-kind="' + (verification.kind || '') + '" role="status">' +
      escapeHtml(message) + '</p>';
  }

  function suggestionsMarkup(row) {
    const suggestions = row.suggestions;
    if (!suggestions.open) return '';
    let body = '';
    if (suggestions.loading) {
      body = '<p class="pd-suggestion-loading" data-testid="suggestion-loading">Reading directories from the Agent…</p>';
    } else if (suggestions.error) {
      body = '<p class="pd-suggestion-error" data-testid="suggestion-error">' + escapeHtml(suggestions.error) + '</p>';
    } else if (!suggestions.items.length) {
      body = '<p class="pd-suggestion-empty" data-testid="suggestion-empty">No matching directory in this folder.</p>';
    } else {
      body = suggestions.items.map((item, index) => {
        const itemPath = typeof item === 'string' ? item : item.path;
        return '<button type="button" class="pd-suggestion" role="option" data-testid="suggestion-row" ' +
          'data-suggestion-index="' + index + '" data-suggestion-path="' + escapeHtml(itemPath) + '" ' +
          'aria-selected="' + (suggestions.index === index) + '" ' +
          'data-suggestion-selected="' + (suggestions.index === index) + '">' +
          '<span class="pd-suggestion-name">' + escapeHtml(baseName(itemPath)) + '/</span>' +
          '<span class="pd-suggestion-path">' + escapeHtml(itemPath) + '</span>' +
          '</button>';
      }).join('');
    }
    const more = suggestions.more > 0
      ? '<div class="pd-suggestion-more"><span>Showing ' + suggestions.items.length + ' of ' +
        (suggestions.items.length + suggestions.more) + ' directories</span>' +
        '<button type="button" class="pd-ghost" data-action="browse" data-row="' + row.id + '">Browse</button></div>'
      : '';
    return '<div class="pd-suggestions" role="listbox" id="suggestions-' + row.id + '" data-testid="directory-suggestions">' +
      '<div class="pd-suggestions-head"><span>Directories on ' + escapeHtml(state.agents[row.agentId].label) + '</span>' +
      '<span>↑↓ · Enter</span></div>' + body + more + '</div>';
  }

  function agentOptions(row) {
    return Object.entries(state.agents).map(([id, agent]) =>
      '<option value="' + escapeHtml(id) + '" ' + (row.agentId === id ? 'selected' : '') + '>' +
      escapeHtml(agent.label) + ' · ' + (agent.status === 'online' ? 'Online' : 'Offline') +
      '</option>').join('');
  }

  function locationMarkup(row, index, stacked) {
    const top = stacked
      ? '<div class="pd-location-top"><span class="pd-caption">Location ' + (index + 1) + '</span>' +
        '<button type="button" class="pd-ghost" data-action="remove" data-row="' + row.id + '" ' +
        'data-testid="location-remove" aria-label="Remove Existing Location">' + ICON_TRASH + ' Remove</button></div>'
      : '';
    const remove = stacked ? '' :
      '<button type="button" class="pd-ghost pd-icon-button pd-remove-icon" data-action="remove" data-row="' +
      row.id + '" data-testid="location-remove" aria-label="Remove Existing Location">' + ICON_TRASH + '</button>';
    return '<div class="pd-location" data-testid="location-row" data-row-id="' + row.id + '">' + top +
      '<div class="pd-field">' +
        '<label for="agent-' + row.id + '">Agent</label>' +
        '<select id="agent-' + row.id + '" data-testid="location-agent" data-row="' + row.id + '">' +
          agentOptions(row) + '</select>' +
      '</div>' +
      '<div class="pd-field">' +
        '<div class="pd-field-head">' +
          '<label for="directory-' + row.id + '">Directory</label>' +
          '<button type="button" class="pd-ghost" data-action="browse" data-row="' + row.id + '" ' +
            'data-testid="directory-browse" ' + (agentStatus(row.agentId) !== 'online' ? 'disabled' : '') + '>' +
            ICON_FOLDER + ' Browse</button>' +
        '</div>' +
        '<textarea class="pd-path-input" id="directory-' + row.id + '" data-testid="directory-input" ' +
          'data-row="' + row.id + '" rows="1" spellcheck="false" autocomplete="off" ' +
          'aria-autocomplete="list" aria-expanded="' + row.suggestions.open + '" ' +
          'aria-controls="suggestions-' + row.id + '" aria-describedby="status-' + row.id + '" ' +
          'placeholder="/Users/you/code/project">' + escapeHtml(row.path) + '</textarea>' +
        suggestionsMarkup(row) +
        statusMarkup(row) +
      '</div>' + remove + '</div>';
  }

  function browseMarkup() {
    const browse = state.browse;
    if (!browse) return '';
    const agent = state.agents[browse.agentId];
    const crumbs = breadcrumbOf(browse.current);
    let crumbMarkup = '<button type="button" data-action="browse-nav" data-path="/">/</button>';
    crumbs.forEach((segment, index) => {
      if (index > 0) crumbMarkup += '<span aria-hidden="true">/</span>';
      crumbMarkup += '<button type="button" data-action="browse-nav" ' +
        'data-path="' + escapeHtml(segment.path) + '">' + escapeHtml(segment.label) + '</button>';
    });
    let body = '';
    if (browse.loading) {
      body = '<p class="pd-browse-empty" data-testid="browse-loading">Reading this folder from ' + escapeHtml(agent.label) + '…</p>';
    } else if (browse.error) {
      body = '<div class="pd-browse-error" data-testid="browse-error" role="alert">' +
        '<span>' + escapeHtml(browse.error) + '</span>' +
        '<button type="button" data-action="browse-retry">Retry</button></div>';
    } else {
      const rows = browse.rows.slice(0, BROWSE_LIMIT);
      if (!rows.length && !browse.files.length) {
        body = '<p class="pd-browse-empty" data-testid="browse-empty">This folder is empty. You can select it as the current directory.</p>';
      } else {
        body = rows.map((path) =>
          '<button type="button" class="pd-browse-row" data-action="browse-enter" data-path="' + escapeHtml(path) + '" ' +
          'data-testid="browse-row">' + ICON_FOLDER + '<span>' + escapeHtml(baseName(path)) + '</span>' +
          '<span aria-hidden="true">›</span></button>').join('');
        for (const file of browse.files.slice(0, 12)) {
          body += '<button type="button" class="pd-browse-row" disabled data-testid="browse-file">' +
            '<span>' + escapeHtml(baseName(file)) + '</span><span>file</span></button>';
        }
        if (browse.more > 0) {
          body += '<p class="pd-suggestion-more">Showing first ' + BROWSE_LIMIT + ' of ' +
            (browse.rows.length) + ' directories. Refine the typed path or use search.</p>';
        }
      }
    }
    return '<div class="pd-browse-layer" data-testid="browse-layer">' +
      '<section class="pd-browse" role="dialog" aria-modal="true" aria-label="Choose a directory" data-testid="browse-dialog">' +
        '<div class="pd-browse-head"><h3>Choose a directory on ' + escapeHtml(agent.label) + '</h3>' +
          '<button type="button" class="pd-ghost pd-icon-button" data-action="browse-cancel" aria-label="Cancel">' + ICON_CLOSE + '</button></div>' +
        '<div class="pd-browse-tools">' +
          '<button type="button" class="pd-ghost pd-icon-button" data-action="browse-up" aria-label="Parent directory" ' +
            'data-testid="browse-parent" ' + (isRoot(browse.current) ? 'disabled' : '') + '>' + ICON_CHEVRON + '</button>' +
          '<div class="pd-breadcrumb" data-testid="browse-breadcrumb">' + crumbMarkup + '</div>' +
        '</div>' +
        (browse.notice ? '<p class="pd-browse-notice" data-testid="browse-notice">' + escapeHtml(browse.notice) + '</p>' : '') +
        '<div class="pd-browse-list" data-testid="browse-list">' + body + '</div>' +
        '<div class="pd-browse-foot"><span class="pd-current-path" data-testid="browse-current">' +
          escapeHtml(browse.current) + '</span><span class="pd-actions">' +
          '<button type="button" data-action="browse-cancel" data-testid="browse-cancel">Cancel</button>' +
          '<button type="button" class="pd-primary" data-action="browse-confirm" data-testid="browse-confirm" ' +
            (browse.loading || browse.error ? 'disabled' : '') + '>Select this folder</button>' +
        '</span></div>' +
      '</section></div>';
  }

  function productMarkup() {
    const stacked = state.view === 'app';
    const rowsMarkup = state.rows.map((row, index) => locationMarkup(row, index, stacked)).join('');
    const sections =
      '<section class="pd-section">' +
        '<div class="pd-section-head"><div><h3>Identity</h3></div></div>' +
        '<div class="pd-field"><label for="project-name">Name</label>' +
          '<input id="project-name" type="text" value="Nession" autocomplete="off"></div>' +
      '</section>' +
      '<section class="pd-section">' +
        '<div class="pd-section-head"><div><h3>Existing Locations</h3>' +
          '<p class="pd-help">Optional. Directories the selected Agent can start Sessions from. ' +
            'The Agent owns the filesystem; the Project stores only agent and absolute path.</p></div>' +
          '<button type="button" class="pd-ghost" data-action="add" data-testid="location-add">+ Add Location</button></div>' +
        rowsMarkup +
      '</section>';
    const toast = state.toast
      ? '<div class="pd-toast" data-testid="toast" data-error="' + state.toast.error + '" role="status">' +
        escapeHtml(state.toast.message) + '</div>'
      : '';
    const browse = browseMarkup();

    if (stacked) {
      return '<div class="pd-app" data-experience="app">' +
        '<header class="pd-page-header">' +
          '<button type="button" class="pd-ghost pd-icon-button" data-action="back" aria-label="Back to Project">' + ICON_CHEVRON + '</button>' +
          '<h2>Project settings</h2><span></span></header>' +
        '<div class="pd-page-body" data-testid="project-form-body">' + sections + '</div>' +
        '<footer class="pd-page-footer"><button type="button" class="pd-primary" data-action="save" data-testid="project-save">Save changes</button></footer>' +
        browse + '</div>' + toast;
    }
    return '<div class="pd-web" data-experience="web">' +
      '<div class="pd-backdrop" aria-hidden="true"><div class="pd-backdrop-side"><b>Nession</b>' +
        '<div class="pd-backdrop-row"></div><div class="pd-backdrop-row short"></div><div class="pd-backdrop-row"></div>' +
        '<div class="pd-backdrop-row short"></div></div>' +
        '<div class="pd-backdrop-main"><div class="pd-backdrop-title"></div><div class="pd-backdrop-line"></div>' +
        '<div class="pd-backdrop-line short"></div><div class="pd-backdrop-line"></div></div></div>' +
      '<div class="pd-scrim" aria-hidden="true"></div>' +
      '<section class="pd-dialog" role="dialog" aria-modal="true" aria-labelledby="pd-dialog-title" data-testid="project-settings-dialog">' +
        '<header class="pd-header"><h2 id="pd-dialog-title">Project settings</h2>' +
          '<button type="button" class="pd-ghost pd-icon-button" data-action="back" aria-label="Close">' + ICON_CLOSE + '</button></header>' +
        '<div class="pd-body" data-testid="project-form-body">' + sections + '</div>' +
        '<footer class="pd-footer"><button type="button" data-action="back">Cancel</button>' +
          '<button type="button" class="pd-primary" data-action="save" data-testid="project-save">Save</button></footer>' +
      '</section>' + browse + '</div>' + toast;
  }

  const product = document.getElementById('product');
  let rendering = false;

  function captureFocus() {
    const active = document.activeElement;
    if (!product || !active || !product.contains(active)) return null;
    const testid = active.getAttribute?.('data-testid');
    if (!testid) return null;
    return {
      testid,
      row: active.getAttribute('data-row'),
      start: typeof active.selectionStart === 'number' ? active.selectionStart : null,
      end: typeof active.selectionEnd === 'number' ? active.selectionEnd : null,
    };
  }

  function restoreFocus(info) {
    if (!info) return;
    const selector = '[data-testid="' + info.testid + '"]' +
      (info.row ? '[data-row="' + info.row + '"]' : '');
    const next = product.querySelector(selector);
    if (!next) return;
    next.focus({ preventScroll: true });
    if (info.start != null && typeof next.setSelectionRange === 'function') {
      next.setSelectionRange(info.start, info.end ?? info.start);
    }
  }

  function render() {
    if (!product || rendering) return;
    const focus = captureFocus();
    rendering = true;
    try {
      product.innerHTML = productMarkup();
    } finally {
      rendering = false;
    }
    restoreFocus(focus);
    renderInspector();
    if (REVIEW_DEBUG) {
      window.__pd = {
        state,
        helpers: {
          listDirectories, completionOf, parentOf, breadcrumbOf, normalizeDir,
          agentStatus, agentUnsupported, cacheSize: () => autocompleteCache.size,
        },
      };
    }
  }

  function applyScenario(scenario) {
    state.scenario = scenario;
    state.agents = structuredClone(AGENT_INFO);
    autocompleteCache.clear();
    state.rows.forEach((row) => {
      invalidateRow(row);
      row.suggestions = { open: false, loading: false, items: [], index: 0, error: null, more: 0, parent: '' };
    });
    if (scenario === 'delayed') {
      // Long enough that a reviewer can switch Agent while the reply is in
      // flight, even with tool-call latency between two interactions.
      state.agents.macbook.delay = 12000;
    }
    if (scenario === 'offline') {
      state.agents['devbox-01'].status = 'offline';
    }
    if (scenario === 'legacy') {
      state.rows = state.rows.slice(0, 1);
      state.rows[0].agentId = 'legacy-node';
      state.rows[0].path = '/srv/legacy';
    }
    if (scenario === 'denied') {
      state.rows = state.rows.slice(0, 1);
      state.rows[0].agentId = 'macbook';
      state.rows[0].path = '/Users/nathan/restricted';
    }
    if (scenario === 'large') {
      const tree = BASE_TREES.macbook;
      if (!tree.dirs.includes('/Users/nathan/code/clients')) {
        tree.dirs.push('/Users/nathan/code/clients');
        for (let i = 1; i <= 120; i += 1) {
          tree.dirs.push('/Users/nathan/code/clients/client-' + String(i).padStart(3, '0'));
        }
      }
      state.rows = state.rows.slice(0, 1);
      state.rows[0].agentId = 'macbook';
      state.rows[0].path = '/Users/nathan/code/clients/';
    }
    if (scenario === 'paste') {
      state.rows = state.rows.slice(0, 1);
      state.rows[0].agentId = 'macbook';
      state.rows[0].path = '/Users/nathan/code/nession/docs/architecture/acceptance-cases-and-very-long-project-location-paths';
      const tree = BASE_TREES.macbook;
      if (!tree.dirs.includes(state.rows[0].path)) tree.dirs.push(state.rows[0].path);
    }
    if (scenario === 'default') {
      state.rows = [makeRow('macbook', '/Users/nathan/code/')];
    }
    if (scenario === 'baseline') {
      state.rows = [makeRow('macbook', '/Users/nathan/legacy-project', {
        agentId: 'macbook',
        path: '/Users/nathan/legacy-project',
      })];
    }
    if (scenario === 'reconnect') {
      state.connectionRevision += 1;
      state.agents.macbook.delay = 1100;
      if (!state.rows.length) state.rows.push(makeRow('macbook', ''));
      state.rows.forEach((row) => invalidateRow(row));
      const target = state.rows[0];
      target.agentId = 'macbook';
      target.path = '/Users/nathan/code/nession';
      showToast('Connection revision advanced; any in-flight reply now belongs to the old connection.', false);
    }
    render();
    const row = state.rows[0];
    if (row && row.path.trim() && (scenario === 'denied' || scenario === 'legacy' || scenario === 'paste' || scenario === 'baseline')) {
      void verifyRow(row.id);
    }
    if (row && scenario === 'reconnect') {
      void verifyRow(row.id);
    }
    if (row && scenario === 'paste') {
      setTimeout(() => {
        const input = document.querySelector('[data-testid="directory-input"]');
        input?.focus();
        input?.setSelectionRange(input.value.length, input.value.length);
      }, 0);
    }
    if (scenario === 'large') {
      scheduleSuggest(row.id);
    }
  }

  function onProductClick(event) {
    const button = event.target.closest('button');
    if (!button || button.disabled) return;
    const action = button.dataset.action;
    const rowId = button.dataset.row;
    if (action === 'add') {
      const agentId = state.agents.macbook.status === 'online' ? 'macbook' : 'devbox-01';
      state.rows.push(makeRow(agentId, ''));
      render();
      const rows = document.querySelectorAll('[data-testid="directory-input"]');
      rows[rows.length - 1]?.focus();
      return;
    }
    if (action === 'remove') {
      state.rows = state.rows.filter((row) => row.id !== rowId);
      if (state.browse && state.browse.rowId === rowId) state.browse = null;
      render();
      return;
    }
    if (action === 'browse') {
      void openBrowse(rowId);
      return;
    }
    if (action === 'browse-up') {
      const parent = parentOf(state.browse?.current);
      if (parent) browseNavigate(parent);
      return;
    }
    if (action === 'browse-nav') {
      browseNavigate(button.dataset.path);
      return;
    }
    if (action === 'browse-enter') {
      browseNavigate(button.dataset.path);
      return;
    }
    if (action === 'browse-retry') {
      const requested = state.browse?.errorKind === 'not_found' ? ROOT_PATH : state.browse?.current;
      void loadBrowseFrom(requested || ROOT_PATH, { allowAncestor: true });
      return;
    }
    if (action === 'browse-cancel') {
      cancelBrowse();
      return;
    }
    if (action === 'browse-confirm') {
      confirmBrowse();
      return;
    }
    if (action === 'save') {
      void save();
      return;
    }
    if (action === 'back') {
      if (state.browse) {
        cancelBrowse();
      } else {
        showToast('Prototype: Back/Cancel would close the Project form without writing.', false);
      }
    }
  }

  function onSuggestionClick(event) {
    const suggestion = event.target.closest('[data-suggestion-index]');
    if (!suggestion) return;
    const row = suggestion.closest('[data-row-id]');
    const rowId = row?.getAttribute('data-row-id');
    const index = Number(suggestion.getAttribute('data-suggestion-index'));
    const target = findRow(rowId);
    if (!target || !target.suggestions.items[index]) return;
    chooseSuggestion(rowId, target.suggestions.items[index]);
  }

  function onDirectoryInput(event) {
    const input = event.target.closest('[data-testid="directory-input"]');
    if (!input) return;
    const rowId = input.getAttribute('data-row');
    const row = findRow(rowId);
    if (!row) return;
    row.path = input.value;
    row.seq += 1;
    row.suggestions.open = false;
    row.suggestions.items = [];
    row.suggestions.index = -1;
    setVerification(row, { status: 'idle' });
    // Preserve focus/caret while re-rendering the rest of the product.
    const start = input.selectionStart;
    const end = input.selectionEnd;
    render();
    const next = document.querySelector('[data-testid="directory-input"][data-row="' + rowId + '"]');
    if (next) {
      next.focus();
      next.setSelectionRange(start, end);
    }
    if (completionOf(row.path) && agentStatus(row.agentId) === 'online') {
      scheduleSuggest(rowId);
    }
  }

  function onDirectoryKeyDown(event) {
    const input = event.target.closest('[data-testid="directory-input"]');
    if (!input) return;
    const rowId = input.getAttribute('data-row');
    const row = findRow(rowId);
    if (!row) return;
    if (event.key === 'ArrowDown' && row.suggestions.open) {
      event.preventDefault();
      moveSuggestion(rowId, 1);
    } else if (event.key === 'ArrowUp' && row.suggestions.open) {
      event.preventDefault();
      moveSuggestion(rowId, -1);
    } else if (event.key === 'Enter' && !event.shiftKey) {
      event.preventDefault();
      const accepted = row.suggestions.open && acceptSuggestion(rowId);
      if (!accepted) {
        row.suggestions.open = false;
        render();
        void verifyRow(rowId);
      }
    } else if (event.key === 'Escape' && row.suggestions.open) {
      event.preventDefault();
      row.suggestions.open = false;
      render();
    }
  }

  function onBlur(event) {
    // Re-rendering the product replaces the focused textarea; that synthetic
    // focusout must not be treated as the user leaving the field.
    if (rendering) return;
    const input = event.target.closest?.('[data-testid="directory-input"]');
    if (!input || !input.isConnected) return;
    const rowId = input.getAttribute('data-row');
    const row = findRow(rowId);
    if (!row) return;
    const next = event.relatedTarget;
    // Focus moving to another control in the form (Save, Browse, the Agent
    // select) is not a validation boundary, and replacing the DOM during
    // focusout would swallow the click that caused it.
    if (next && next.closest && product.contains(next)) return;
    const pathAtBlur = normalizeDir(row.path);
    const agentAtBlur = row.agentId;
    // Defer past the click that moved focus, then validate only if this exact
    // row value is still current.
    setTimeout(() => {
      const current = findRow(rowId);
      if (!current || current.agentId !== agentAtBlur || normalizeDir(current.path) !== pathAtBlur) return;
      current.suggestions.open = false;
      render();
      if (current.path.trim()) void verifyRow(rowId);
    }, 0);
  }

  function onAgentChange(event) {
    const select = event.target.closest('[data-testid="location-agent"]');
    if (!select) return;
    changeAgent(select.getAttribute('data-row'), select.value);
  }

  function onKeyDown(event) {
    if (event.key === 'Escape' && state.browse) {
      event.preventDefault();
      cancelBrowse();
    }
  }

  function initView() {
    const device = document.querySelector('[data-np-device]');
    const width = Number(getComputedStyle(device).getPropertyValue('--np-device-width').replace('px', '')) ||
      device.getBoundingClientRect().width;
    state.view = width <= 700 ? 'app' : 'web';
    render();
  }

  document.addEventListener('np:resize', (event) => {
    if (!event.target || !event.target.hasAttribute('data-np-device')) return;
    const width = Number(event.detail?.width) || event.target.getBoundingClientRect().width;
    const next = width <= 700 ? 'app' : 'web';
    if (next !== state.view) {
      state.view = next;
      state.browse = null;
      render();
    }
  });

  product?.addEventListener('click', onProductClick);
  product?.addEventListener('click', onSuggestionClick);
  product?.addEventListener('input', onDirectoryInput);
  product?.addEventListener('keydown', onDirectoryKeyDown);
  product?.addEventListener('change', onAgentChange);
  product?.addEventListener('focusout', onBlur);
  document.addEventListener('keydown', onKeyDown);

  document.querySelectorAll('[data-fixture]').forEach((button) => {
    button.addEventListener('click', () => {
      document.querySelectorAll('[data-fixture]').forEach((candidate) =>
        candidate.setAttribute('aria-pressed', String(candidate === button)));
      applyScenario(button.dataset.fixture);
    });
  });

  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', initView, { once: true });
  } else {
    initView();
  }
})();
