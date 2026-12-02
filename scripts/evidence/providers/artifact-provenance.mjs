// Artifact / provenance source provider (#4892).
// Owns immutable artifact, toolchain, independent-replacement and CI-cost
// provenance receipts. All historical scoping comes from data bindings.

import { bindingsFor } from '../bindings.mjs';
import { executeBindings } from '../codecs.mjs';
import { sourceContext } from '../source-context.mjs';
import { appendBindingEvidence, providerResult } from './provider-helpers.mjs';

export function createArtifactProvenanceProvider() {
  return {
    id: 'artifact.provenance',
    domain: 'artifact',
    supports(query) {
      return ['pr', 'staging', 'post-merge'].includes(query.stage);
    },
    async collect(query, reader) {
      const context = await sourceContext(query, reader);
      const bindings = bindingsFor('artifact.provenance', query);
      const bound = await executeBindings('artifact.provenance', query, context, bindings);
      const evidence = [];
      const errors = [...bound.errors];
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
