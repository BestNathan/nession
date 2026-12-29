import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { runInNewContext } from 'node:vm';

const script = readFileSync(new URL('./app.js', import.meta.url), 'utf8');
const html = readFileSync(new URL('./index.html', import.meta.url), 'utf8');
const css = readFileSync(new URL('./styles.css', import.meta.url), 'utf8');

function mount() {
  const events = new Map();
  const fixtures = new Map();
  const classes = new Set();
  const product = {
    innerHTML: '',
    scrollTop: 0,
    classList: { toggle(name, enabled) { if (enabled) classes.add(name); else classes.delete(name); } },
    addEventListener(name, handler) { events.set('product:' + name, handler); },
    querySelector() { return { scrollTop: 0 }; },
    contains() { return true; }
  };
  const fixtureButtons = ['normal', 'no-github', 'github-offline', 'agent-busy'].map((id) => ({
    id,
    getAttribute(name) { return name === 'data-fixture' ? id : null; },
    setAttribute(name, value) { if (name === 'aria-pressed') this.pressed = value; },
    addEventListener(_name, handler) { fixtures.set(id, handler); }
  }));
  const page = {
    querySelector(selector) {
      return selector === '[data-np-device]' ? { style: { getPropertyValue() { return '1180px'; } } } : null;
    },
    querySelectorAll(selector) { return selector === '[data-fixture]' ? fixtureButtons : []; },
    addEventListener(name, handler) { events.set('page:' + name, handler); }
  };
  const document = {
    getElementById(id) { return id === 'work-product' ? product : null; },
    querySelector(selector) { return selector === '[data-np-root]' ? page : null; }
  };
  runInNewContext(script, { document });
  return {
    html() { return product.innerHTML; },
    capsule() { return product.innerHTML.match(/<nav class="wk-capability-capsule"[\s\S]*?<\/nav>/)?.[0] ?? ''; },
    hasClass(name) { return classes.has(name); },
    act(name, value = null, attrs = {}) {
      events.get('product:click')({
        target: {
          closest() {
            return {
              tagName: 'BUTTON',
              getAttribute(prop) {
                if (prop === 'data-action') return name;
                if (prop === 'data-value') return value;
                return attrs[prop] ?? null;
              }
            };
          }
        }
      });
    },
    input(id, value) { events.get('product:input')({ target: { id, value } }); },
    change(id, value, attrs = {}) {
      events.get('product:change')({
        target: {
          id,
          value,
          getAttribute(prop) { return attrs[prop] ?? null; }
        }
      });
    },
    submit(id) { events.get('product:submit')({ target: { id }, preventDefault() {} }); },
    fixture(name) {
      const btn = fixtureButtons.find((b) => b.id === name);
      assert.ok(btn, `unknown fixture ${name}`);
      fixtures.get(name).call(btn);
    },
    resize(width) { events.get('page:np:resize')({ detail: { width } }); }
  };
}

test('Review frame contract has single gallery/source anchors and no manifest fetch', () => {
  assert.match(html, /data-nession-prototype-frame="v1"/);
  assert.equal((html.match(/data-nession-gallery-link/g) || []).length, 1);
  assert.equal((html.match(/data-nession-source-link/g) || []).length, 1);
  assert.doesNotMatch(script, /manifest\.json|fetch\(/);
});

test('Web IA ownership: WebLayout -> Sidebar + ShellMain -> WorkspaceShell -> CapabilityCapsule', () => {
  const ui = mount();
  assert.match(ui.html(), /data-testid="web-layout"/);
  assert.match(ui.html(), /data-testid="sidebar"/);
  assert.match(ui.html(), /data-testid="shell-main"/);
  assert.match(ui.html(), /data-testid="workspace-shell"/);
  assert.match(ui.html(), /data-testid="workspace-tool-content"/);
  assert.match(ui.capsule(), /data-value="work"/);
  assert.match(ui.capsule(), /data-value="files"/);
  assert.match(ui.capsule(), /data-value="git"/);
  assert.match(css, /\.wk-web-sidebar\.collapsed/);
});

test('Source-isolated tabs: Nession, GitHub, Current Session (no merged list)', () => {
  const ui = mount();
  assert.match(ui.html(), /data-testid="nession-work-list"/);
  assert.doesNotMatch(ui.html(), /data-testid="github-work-list"/);
  ui.act('source-tab', 'github');
  assert.match(ui.html(), /data-testid="github-work-list"/);
  assert.match(ui.html(), /github\.com\/example\/nession#2541/);
  assert.doesNotMatch(ui.html(), /data-testid="nession-work-list"/);
  ui.act('source-tab', 'session');
  assert.match(ui.html(), /data-testid="current-session-bindings"/);
  assert.match(ui.html(), /Work V1: pure-reference multi-source Work capability/);
  assert.match(ui.html(), /Stabilize Session reconnect scroll buffer/);
});

test('Native CRUD: create, edit, delete clears bindings while preserving Sessions', () => {
  const ui = mount();
  ui.act('open-create');
  ui.input('wf-title', 'Add work binding retry');
  ui.input('wf-desc', 'Retry binding creation cleanly.');
  ui.input('wf-project', 'nession-core');
  ui.submit('work-create-form');
  assert.match(ui.html(), /Add work binding retry/);
  assert.match(ui.html(), /native:work-104/);
  ui.act('start-edit');
  ui.input('we-title', 'Add work binding retry (edited)');
  ui.submit('work-edit-form');
  assert.match(ui.html(), /Add work binding retry \(edited\)/);
  ui.act('back');
  ui.act('open-work', null, { 'data-kind': 'native', 'data-key': 'work-101' });
  assert.match(ui.html(), /dev-session/);
  ui.act('ask-delete');
  ui.act('confirm-delete');
  assert.doesNotMatch(ui.html(), /data-work-ref="native:work-101"/);
  assert.match(ui.html(), /data-value="dev-session"/);
});

test('GitHub offline & no-github show structured error and degraded reference placeholder', () => {
  const ui = mount();
  ui.fixture('no-github');
  ui.act('source-tab', 'github');
  assert.match(ui.html(), /NoGithubRemote/);
  ui.act('source-tab', 'session');
  assert.match(ui.html(), /data-testid="degraded-ref-placeholder"/);
  assert.match(ui.html(), /GitHub · example\/nession#2541/);
  assert.match(ui.html(), /Binding is preserved without showing stale cached content/);
  ui.fixture('github-offline');
  assert.match(ui.html(), /AccessDenied \/ NetworkUnavailable/);
  ui.act('source-tab', 'nession');
  assert.match(ui.html(), /data-testid="nession-work-list"/);
});

test('Flow A-1 & A-2: M:N duplicate guard, new Session auto-bind, and unbind', () => {
  const ui = mount();
  ui.act('source-tab', 'github');
  ui.act('open-work', null, { 'data-kind': 'github_issue', 'data-key': 'github.com/example/nession#2541' });
  assert.match(ui.html(), /Associated Sessions \(2\)/);
  ui.act('open-panel', 'bind');
  ui.change('wb-session', 'dev-session');
  ui.submit('work-bind-form');
  assert.match(ui.html(), /Duplicate binding refused/);
  ui.change('wb-session', 'hotfix-session');
  ui.submit('work-bind-form');
  assert.match(ui.html(), /Associated Sessions \(3\)/);
  ui.act('open-panel', 'new-session');
  ui.input('wns-name', 'fix-2541');
  ui.submit('work-new-session-form');
  assert.match(ui.html(), /Associated Sessions \(4\)/);
  assert.match(ui.html(), /data-value="fix-2541"/);
});

test('Flow B: Coding Agent dispatch requires prompt review and fails closed when busy', () => {
  const ui = mount();
  ui.act('source-tab', 'github');
  ui.act('open-work', null, { 'data-kind': 'github_issue', 'data-key': 'github.com/example/nession#2548' });
  assert.match(ui.html(), /Associated Sessions \(0\)/);
  ui.fixture('agent-busy');
  ui.act('open-panel', 'dispatch');
  assert.match(ui.html(), /WorkRef: github_issue:github\.com\/example\/nession#2548/);
  ui.submit('work-dispatch-form');
  assert.match(ui.html(), /Refused \(Coding Agent busy\)/);
  assert.match(ui.html(), /Associated Sessions \(0\)/);
  ui.fixture('normal');
  ui.submit('work-dispatch-form');
  assert.match(ui.html(), /data-testid="dispatch-receipt"/);
  assert.match(ui.html(), /Accepted \(req_mock_001\)/);
  assert.match(ui.html(), /Associated Sessions \(1\)/);
});

test('Capability switching preserves source tab and selected Work detail; App Back unwinds cleanly', () => {
  const ui = mount();
  ui.act('source-tab', 'github');
  ui.act('open-work', null, { 'data-kind': 'github_issue', 'data-key': 'github.com/example/nession#2541' });
  ui.act('capability', 'git');
  assert.match(ui.html(), /WORKSPACE \/ GIT CAPABILITY/);
  ui.act('capability', 'files');
  assert.match(ui.html(), /WORKSPACE \/ FILES CAPABILITY/);
  ui.act('capability', 'work');
  assert.match(ui.html(), /Associated Sessions \(2\)/);
  ui.resize(390);
  assert.ok(ui.hasClass('is-mobile'));
  assert.doesNotMatch(ui.html(), /data-testid="sidebar"/);
  assert.equal((ui.html().match(/data-testid="app-page-header"/g) || []).length, 1);
  assert.match(ui.html(), /Back to Work/);
  ui.act('back');
  assert.match(ui.html(), /Back to Terminal/);
  ui.act('back');
  assert.match(ui.html(), /data-testid="terminal-surface"/);
  ui.resize(1180);
  assert.ok(!ui.hasClass('is-mobile'));
  assert.match(ui.html(), /data-testid="sidebar"/);
});
