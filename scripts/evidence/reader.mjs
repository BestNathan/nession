// Bounded, request-local TrustedReadContext for Unified Evidence Infrastructure (#4859).
// Deduplicates identical read-only GitHub API reads within a single collection run
// without introducing any global persistent cache or unbounded retries.

import { execFileSync } from 'node:child_process';

export const DEFAULT_REQUEST_TIMEOUT_MS = 20000;
export const DEFAULT_MAX_JSON_CACHE_ENTRIES = 64;
// A single GitHub Actions page carries full repository metadata per run.
// Keep reads bounded while accommodating legitimate 100-run pages.
const MAX_GITHUB_JSON_BYTES = 8 * 1024 * 1024;

function defaultGithubJsonSync(apiPath, timeoutMs = DEFAULT_REQUEST_TIMEOUT_MS) {
  try {
    return JSON.parse(execFileSync('gh', ['api', apiPath], {
      encoding: 'utf8',
      timeout: timeoutMs,
      maxBuffer: MAX_GITHUB_JSON_BYTES,
      stdio: ['ignore', 'pipe', 'pipe'],
    }));
  } catch (error) {
    const status = /^gh: .* \(HTTP ([45][0-9]{2})\)$/m.exec(String(error.stderr ?? ''))?.[1];
    if (status) throw new Error('GitHub API ' + status + ' for ' + apiPath, {cause:error});
    throw error;
  }
}

async function defaultPublicActionsJson(apiPath, timeoutMs) {
  const response = await fetch('https://api.github.com' + apiPath, {
    headers: { Accept: 'application/vnd.github+json' },
    redirect: 'error',
    signal: AbortSignal.timeout(timeoutMs),
  });
  if (!response.ok) throw Error('Public GitHub Actions readback failed with HTTP ' + response.status);
  return response.json();
}

export function createTrustedReadContext({
  requestJson = defaultGithubJsonSync,
  requestPublicActionsJson = defaultPublicActionsJson,
  requestText = null,
  sourceManifest = null,
  acceptanceSources = null,
  issueBody = null,
  issue = null,
  workspace = null,
  metricsRoot = null,
  timeoutMs = DEFAULT_REQUEST_TIMEOUT_MS,
  maxCacheEntries = DEFAULT_MAX_JSON_CACHE_ENTRIES,
  now = () => new Date(),
} = {}) {
  const jsonCache = new Map();
  const inFlight = new Map();
  const stats = {
    api_calls: 0,
    cache_hits: 0,
    errors: 0,
    paths_read: [],
  };

  async function readJson(apiPath, request, scope = '') {
    const path = String(apiPath ?? '').trim();
    if (!path.startsWith('/')) {
      throw new Error('trusted API path must start with "/": ' + path);
    }
    const key = scope + path;
    if (jsonCache.has(key)) {
      stats.cache_hits += 1;
      return jsonCache.get(key);
    }
    if (inFlight.has(key)) {
      stats.cache_hits += 1;
      return inFlight.get(key);
    }
    const promise = Promise.resolve().then(async () => {
      stats.api_calls += 1;
      stats.paths_read.push(key);
      try {
        const result = await request(path, timeoutMs);
        if (jsonCache.size < maxCacheEntries) {
          jsonCache.set(key, result);
        }
        return result;
      } catch (error) {
        stats.errors += 1;
        throw error;
      } finally {
        inFlight.delete(key);
      }
    });
    inFlight.set(key, promise);
    return promise;
  }

  function getJson(apiPath) {
    return readJson(apiPath, requestJson);
  }

  function getPublicActionsJson(apiPath) {
    const endpoint = /^\/repos\/[\w.-]+\/[\w.-]+\/actions\/(?:jobs\/[1-9]\d*|runs\/[1-9]\d*\/attempts\/[1-9]\d*)$/;
    if (!endpoint.test(apiPath)) throw Error('Invalid public GitHub Actions metadata path');
    return readJson(apiPath, requestPublicActionsJson, 'public:');
  }

  async function getText(apiPath, maxBytes) {
    if (typeof requestText !== 'function') {
      throw new Error('trusted text reader not configured');
    }
    const key = String(apiPath ?? '').trim();
    if (!key.startsWith('/')) {
      throw new Error('trusted text API path must start with "/": ' + key);
    }
    stats.api_calls += 1;
    stats.paths_read.push(key);
    return maxBytes === undefined ? requestText(key) : requestText(key, maxBytes);
  }

  return Object.freeze({
    getJson,
    getPublicActionsJson,
    getText,
    sourceManifest,
    acceptanceSources,
    issueBody,
    issue,
    workspace,
    metricsRoot,
    now,
    getStats() {
      return {
        api_calls: stats.api_calls,
        cache_hits: stats.cache_hits,
        errors: stats.errors,
        unique_paths: jsonCache.size,
      };
    },
  });
}

// Consumers use both synchronous gh clients and asynchronous authenticated
// readers. All pages of an attempt must describe the same complete inventory.
export class IncompleteAttemptJobs extends Error {}

export function completeAttemptJobs(payload) {
  if (!Array.isArray(payload?.jobs)) return false;
  // Historical in-memory receipt adapters sometimes have just the first page
  // without GitHub's count. At 100 jobs this cannot prove completeness.
  return payload.total_count === undefined ? payload.jobs.length < 100 :
    Number.isSafeInteger(payload.total_count) && payload.total_count === payload.jobs.length;
}

export function readAttemptJobs(request, firstUrl) {
  let total;
  const jobs = [], ids = new Set();
  function fetchPage(page) {
    const response = request(page === 1 ? firstUrl : firstUrl + '&page=' + page);
    const append = payload => {
      total ??= payload?.total_count;
      if (!Number.isSafeInteger(total) || total < 0 || total !== payload?.total_count ||
          !Array.isArray(payload.jobs) || payload.jobs.length !== Math.min(100, total - jobs.length)) {
        throw new IncompleteAttemptJobs('incomplete GitHub job inventory page ' + page);
      }
      for (const job of payload.jobs) {
        if (!Number.isSafeInteger(job?.id) || job.id < 1 || ids.has(job.id)) {
          throw new IncompleteAttemptJobs('invalid or duplicate job in attempt inventory');
        }
        ids.add(job.id);
        jobs.push(job);
      }
      return jobs.length === total ? {total_count:total,jobs} : fetchPage(page + 1);
    };
    return typeof response?.then === 'function' ? response.then(append) : append(response);
  }
  return fetchPage(1);
}
