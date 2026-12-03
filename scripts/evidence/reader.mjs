// Bounded, request-local TrustedReadContext for Unified Evidence Infrastructure (#4859).
// Deduplicates identical read-only GitHub API reads within a single collection run
// without introducing any global persistent cache or unbounded retries.

import { execFileSync } from 'node:child_process';

export const DEFAULT_REQUEST_TIMEOUT_MS = 20000;
export const DEFAULT_MAX_JSON_CACHE_ENTRIES = 64;

function defaultGithubJsonSync(apiPath, timeoutMs = DEFAULT_REQUEST_TIMEOUT_MS) {
  return JSON.parse(execFileSync('gh', ['api', apiPath], {
    encoding: 'utf8',
    timeout: timeoutMs,
    stdio: ['ignore', 'pipe', 'pipe'],
  }));
}

export function createTrustedReadContext({
  requestJson = defaultGithubJsonSync,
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

  async function getJson(apiPath) {
    const key = String(apiPath ?? '').trim();
    if (!key.startsWith('/')) {
      throw new Error('trusted API path must start with "/": ' + key);
    }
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
        const result = await requestJson(key, timeoutMs);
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
