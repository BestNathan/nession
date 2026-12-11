// Artifact / provenance source provider (#4892).
// Owns immutable artifact, toolchain, independent-replacement and CI-cost
// provenance receipts. All historical scoping comes from data bindings.

import { parseReleaseLink, readIssueReleaseMerge, readProductionRelease, readReleasePublicationAtSha } from '../production-release.mjs';
import { buildEvidence } from '../contract.mjs';
import { bindingsFor } from '../bindings.mjs';
import { executeBindings } from '../codecs.mjs';
import { sourceAccess } from '../source-context.mjs';
import { appendBindingEvidence, providerResult } from './provider-helpers.mjs';

export function createArtifactProvenanceProvider() {
  return {
    id: 'artifact.provenance',
    domain: 'artifact',
    supports(query) {
      return ['pr', 'staging', 'post-merge'].includes(query.stage);
    },
    async collect(query, reader) {
      const context = sourceAccess(reader);
      const bindings = bindingsFor('artifact.provenance', query);
      const bound = await executeBindings('artifact.provenance', query, context, bindings);
      const evidence = [];
      const errors = [...bound.errors];
      if (query.stage === 'post-merge') {
        try {
          const repository = query.repository;
          const sha = query.target_sha;
          const get = context.get;
          const pulls = await get('/repos/' + repository + '/commits/' + sha + '/pulls?per_page=10');
          const merge = pulls.some(pull => pull.merge_commit_sha === sha &&
              parseReleaseLink(pull.title, pull.body, repository))
            ? await readIssueReleaseMerge({repository, sha, get, pulls}) : null;
          // The release PR's canonical title/body link is the Issue-lineage
          // provenance; when a release PR does not carry Issue refs, the
          // published tag at the exact commit still authenticates publication.
          const receipt = merge
            ? await readProductionRelease({repository, sha, tag:merge.tag, get})
            : await readReleasePublicationAtSha({repository, sha, get});
          if (receipt) evidence.push(buildEvidence({
            kind: 'source.observation',
            subject: {repository, sha, kind:'commit', id:sha},
            producer: 'artifact-provenance/production-release',
            source: {kind:'github.api', locator:{repository,
              endpoint:'/repos/' + repository + '/actions/runs/' + receipt.run_id +
                '/attempts/' + receipt.run_attempt}},
            relation: {kind:'exact_target', target_sha:sha},
            observed_at: (reader.now?.() ?? new Date()).toISOString(),
            authoritative: true,
            query,
            payload: {observation_type:'release_publication', status:'verified',
              version:receipt.tag, run_id:receipt.run_id, run_attempt:receipt.run_attempt,
              ...(merge ? {release_pr:merge.pr_number, release_pr_head:merge.source_sha} : {}),
              assets:receipt.assets, plugin_distribution:receipt.plugin_distribution},
          }));
        } catch (error) {
          errors.push('Production release publication: ' + error.message);
        }
      }

      for (const result of bound.results) {
        if (result.status !== 'collected') continue;
        const binding = bindings.find((item) => item.id === result.binding_id);
        appendBindingEvidence(evidence, errors, query, reader, binding, result);
      }
      return {
        ...providerResult({
          evidence,
          errors,
          collected: evidence.length,
          reason: evidence.length ? null : 'no artifact provenance observation for this target',
        }),
        compatibility: {
          ci_evidence_args: bound.fields,
        },
      };
    },
  };
}
