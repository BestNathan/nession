// Knowledge publication source provider (#4892).
// Owns protected Knowledge publication, proposal cleanup and writer-policy
// receipts. Historical Issue scope is a data binding, never a provider branch.

import { bindingsFor } from '../bindings.mjs';
import { executeBindings } from '../codecs.mjs';
import { sourceContext } from '../source-context.mjs';
import { appendBindingEvidence, providerResult } from './provider-helpers.mjs';

export function createKnowledgePublicationProvider() {
  return {
    id: 'knowledge.publication',
    domain: 'knowledge',
    supports(query) {
      return ['pr', 'staging', 'post-merge'].includes(query.stage);
    },
    async collect(query, reader) {
      const context = await sourceContext(query, reader);
      const bindings = bindingsFor('knowledge.publication', query);
      const bound = await executeBindings('knowledge.publication', query, context, bindings);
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
          reason: evidence.length ? null : 'no Knowledge publication observation for this target',
        }),
        compatibility: {
          ci_evidence_args: bound.fields,
        },
      };
    },
  };
}
