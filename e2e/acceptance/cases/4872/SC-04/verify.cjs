'use strict';
// #4872 SC-04: the canonical terminal documentation must distinguish the
// interactive Ctrl+D client intent from raw/programmatic 0x04 data and
// reconcile #4695 SC-01 / #4860 scope without erasing #1096/#2581 history;
// the affected Knowledge article must be updated and its public publication
// read back. The read-only Acceptance Agent cannot reach HTTP, so the
// publication half is proven here by an anonymous public Pages readback
// (SCN-08), the same executable readback pattern as #3025 SC-06. This Case
// never writes to a Session, GitHub or the Knowledge branch.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { targetSha } = require('../../../shared/control-mode-cases.cjs');

const KNOWLEDGE_URL = 'https://bestnathan.github.io/nession/data/knowledge.json';
const RAW_BASE = 'https://raw.githubusercontent.com/BestNathan/nession/';
const TITLE = 'Web terminal emulator engine and component ownership';
const ARTICLE_PATH = 'topics/terminal/web-terminal-emulator-engine-and-component-ownership.md';
const DOC = 'docs/design/terminal/interaction-semantics.md';
const README = 'docs/design/terminal/README.md';
const MCP_DOC = 'docs/architecture/mcp.md';
const SHA = /^[0-9a-f]{40}$/;

// Transport-level unavailability is Pending (rerun can resolve it); a public
// page that contradicts the pinned source is a real Fail.
class Unobservable extends Error {}

async function read(url, { json = false, missing = 'fail' } = {}) {
  let response;
  try {
    response = await fetch(url, {
      headers: {
        'User-Agent': 'nession-4872-sc04-public-readback',
        'Cache-Control': 'no-cache',
        Accept: json ? 'application/json' : 'text/plain',
      },
      redirect: 'error',
      cache: 'no-store',
      signal: AbortSignal.timeout(25_000),
    });
  } catch (error) {
    throw new Unobservable('public readback transport unavailable: ' +
      String((error && error.cause && error.cause.code) || (error && error.name) || error));
  }
  if (!response.ok) {
    const retryable = [403, 408, 425, 429, 500, 502, 503, 504].includes(response.status);
    if (retryable || (missing === 'pending' && response.status === 404)) {
      throw new Unobservable('public readback temporarily unavailable: HTTP ' +
        response.status + ' ' + new URL(url).pathname);
    }
    assert.fail('public readback rejected: HTTP ' + response.status + ' ' + new URL(url).pathname);
  }
  return json ? response.json() : response.text();
}

function readTarget(rel) {
  const file = path.resolve(process.cwd(), rel);
  const text = fs.readFileSync(file, 'utf8');
  assert.ok(text.length > 0, rel + ' is empty');
  return text;
}

function requireAll(text, markers, label) {
  for (const marker of markers) {
    assert.ok(text.includes(marker), label + ' is missing: ' + marker);
  }
}

function articleSource(text, url) {
  return Array.isArray(text.sources) && text.sources.includes(url);
}

async function main() {
  const sha = targetSha();

  // 1. Canonical documentation at the exact target SHA: one client-intent
  //    statement, one raw-data statement, and the explicit #4695/#4860
  //    reconciliation with the historical #1096/#2581 evidence intact.
  const interaction = readTarget(DOC);
  requireAll(interaction, [
    '#1096',
    'Control bytes are data on every data path',
    'interactive Ctrl+D chord is client intent',
    '#4872',
    '#4695',
    '#4860',
    'SC-01 keeps ownership',
    'maps Ctrl+D to `0x04`',
    'Alt/Cmd variants',
  ], DOC);
  const readme = readTarget(README);
  requireAll(readme, [
    '#4872',
    'Later amendment',
    '#4695 SC-01',
    '#4860',
    '#1096',
    '#2581',
  ], README);
  const mcp = readTarget(MCP_DOC);
  requireAll(mcp, [
    '#4872',
    'An explicit `Ctrl+D` action is programmatic',
    'still writes `0x04`',
  ], MCP_DOC);

  // 2. Anonymous public README/Knowledge readback: the Pages projection must
  //    claim the protected knowledge branch, and the affected article must be
  //    publicly served with the reconciled content and sources.
  const knowledge = await read(KNOWLEDGE_URL, { json: true, missing: 'pending' });
  assert.equal(knowledge.schema_version, 1, 'unexpected knowledge projection schema');
  assert.equal(knowledge.source && knowledge.source.branch, 'knowledge',
    'public projection must come from the knowledge branch');
  assert.match(String(knowledge.source && knowledge.source.sha), SHA,
    'public projection must pin an exact knowledge commit');
  const articles = Array.isArray(knowledge.articles) ? knowledge.articles : [];
  const article = articles.find((item) => item && item.title === TITLE);
  assert.ok(article, 'public knowledge projection does not contain ' + TITLE);
  assert.equal(article.path, ARTICLE_PATH, 'public article path changed');
  requireAll(String(article.body || ''), [
    '#4872',
    '#4695',
    '#4860',
    '0x04',
    'client intent',
  ], 'public article body');
  for (const url of [
    'https://github.com/BestNathan/nession/issues/4872',
    'https://github.com/BestNathan/nession/issues/4695',
    'https://github.com/BestNathan/nession/issues/4860',
    'https://github.com/BestNathan/nession/pull/4897',
  ]) {
    assert.ok(articleSource(article, url), 'public article sources are missing ' + url);
  }

  // 3. The projected commit must carry the same article bytes, so the readback
  //    is tied to immutable repository content rather than a moving rebuild.
  const rawUrl = RAW_BASE + knowledge.source.sha + '/' + ARTICLE_PATH;
  const rawArticle = await read(rawUrl);
  requireAll(rawArticle, ['#4872', '#4695', '#4860', '0x04'], 'article at knowledge commit');
  assert.equal(
    String(article.body || '').trim(),
    rawArticle.slice(rawArticle.indexOf('---', 4) + 3).trim(),
    'public projection body does not match the article at the pinned commit',
  );

  process.stdout.write(JSON.stringify({
    status: 'pass',
    summary: 'Canonical terminal docs at ' + sha + ' reconcile interactive Ctrl+D with ' +
      '#4695 SC-01 and #4860, and the affected Knowledge article is publicly readable at ' +
      'knowledge@' + knowledge.source.sha,
    evidence: [
      {
        type: 'file',
        value: DOC + ': control-bytes-data and interactive-Ctrl+D-client-intent statements; ' +
          'explicit #4695 SC-01/#4860 reconciliation; #1096 history retained; ' +
          'encoder still maps Ctrl+D to 0x04',
      },
      {
        type: 'file',
        value: README + ': #4872 amendment row plus Later amendment naming #4695 SC-01 and ' +
          '#4860; historical #1096/#2581 entries retained; ' + MCP_DOC +
          ': explicit Ctrl+D action remains programmatic and writes 0x04',
      },
      {
        type: 'pages',
        value: 'public ' + KNOWLEDGE_URL + ' returned HTTP 200 with source.branch=knowledge ' +
          'source.sha=' + knowledge.source.sha + '; article "' + TITLE + '" at ' + ARTICLE_PATH +
          ' carries #4872/#4695/#4860 and 0x04 markers',
      },
      {
        type: 'runtime',
        value: 'anonymous read of ' + rawUrl + ' returned HTTP 200 and the same article body ' +
          'at the projected knowledge commit; Acceptance target ' + sha,
      },
    ],
  }) + '\n');
}

main().catch((error) => {
  const pending = error instanceof Unobservable;
  process.stdout.write(JSON.stringify({
    status: pending ? 'pending' : 'fail',
    summary: String((error && error.message) || error).slice(-4400),
    evidence: pending ? [] : [
      {
        type: 'runtime',
        value: 'canonical Ctrl+D documentation or public Knowledge publication readback ' +
          'for the affected article was not verified',
      },
    ],
  }) + '\n');
  if (!pending) process.exitCode = 1;
});
