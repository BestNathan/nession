// Read-only pinned Acceptance source manifest provider (#4859/#4892).
// The former legacy CI-evidence envelope bridge was deleted in #4892; it was a
// second collection path and is now replaced by source providers + bindings.
// This provider remains because staged source bytes are untrusted data, never
// execution proof, and the manifest grammar is a permanent read-only input.

import { FULL_SHA_PATTERN, buildEvidence } from '../contract.mjs';

function normalizeSha(value) {
  return String(value ?? '').trim().toLowerCase();
}

export function createSourceManifestProvider() {
  return {
    id: 'source.acceptance-manifest',
    domain: 'source',
    supports() {
      return true;
    },
    async collect(query, reader) {
      const manifest = reader.sourceManifest;
      if (!manifest || typeof manifest !== 'object') {
        return {
          status: 'not_applicable',
          reason: 'no pinned acceptance source_manifest present',
          coverage: { complete: true, truncated: false, items_collected: 0 },
          retryable: false,
          evidence: [],
        };
      }
      const repo = query.repository;
      const targetSha = query.target_sha.toLowerCase();
      const observedAt = (reader.now?.() ?? new Date()).toISOString();
      const entries = Array.isArray(manifest.files)
        ? manifest.files
        : Array.isArray(manifest.entries)
          ? manifest.entries
          : [];
      const evidence = [];
      for (const entry of entries.slice(0, 32)) {
        // Each staged file carries its own pinned source commit and branch.
        // The acceptance target is never substituted for an absent pin.
        const commitSha = normalizeSha(entry?.sha ?? entry?.commit ?? entry?.commit_sha);
        const ref = String(entry?.branch ?? entry?.ref ?? '').trim();
        if (!FULL_SHA_PATTERN.test(commitSha) || !ref) continue;
        evidence.push(buildEvidence({
          kind: 'source.observation',
          subject: {
            repository: repo,
            sha: commitSha,
            kind: 'source_tree',
            id: String(entry?.path ?? 'source'),
          },
          producer: 'acceptance-sources',
          source: {
            kind: 'github.source_manifest',
            locator: {
              repository: repo,
              ref,
              commit_sha: commitSha,
            },
          },
          relation: commitSha === targetSha
            ? { kind: 'exact_target', target_sha: targetSha }
            : { kind: 'authenticated_lineage', target_sha: targetSha,
                authenticated: true,
                proof: 'pinned acceptance source ' + ref + '@' + commitSha },
          observed_at: observedAt,
          authoritative: false, // Staged source bytes are untrusted data, never execution proof.
          query,
          payload: {
            observation_type: 'pinned_source_file',
            status: 'staged_read_only',
            path: String(entry?.path ?? ''),
            ...(entry?.sha256 ? { sha256: String(entry.sha256) } : {}),
          },
        }));
      }
      return {
        status: evidence.length > 0 ? 'collected' : 'not_applicable',
        reason: evidence.length > 0 ? null : 'source_manifest has no valid entries',
        coverage: {
          complete: true,
          truncated: entries.length > 32,
          items_collected: evidence.length,
        },
        retryable: false,
        evidence,
      };
    },
  };
}
