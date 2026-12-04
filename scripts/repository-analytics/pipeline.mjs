// Production wiring for the analytics pipeline. One Fact Store and one
// resolver serve inventory, semantic and flow; the stock engine advances
// incrementally between day-end commits.
import { openFactStore } from './fact-store.mjs';
import { createFactResolver } from './fact-resolver.mjs';
import { createStockEngine } from './stock-engine.mjs';
import { createWorkerAnalyzer } from './parser-worker.mjs';
import { semanticFlow } from './semantic-flow.mjs';
import { SEMANTIC_IDENTITY } from './semantic.mjs';

export function createAnalyticsPipeline({ cwd, parserDir = null, factStore = null } = {}) {
  if (typeof cwd !== 'string' || !cwd) throw Error('analytics pipeline requires a repository directory');
  const store = openFactStore(factStore ?? null);
  const analyzer = parserDir ? createWorkerAnalyzer({ parserDir }) : null;
  const resolver = createFactResolver({ cwd, store, analyzer });
  const stockEngine = analyzer ? createStockEngine({ cwd, store, resolver }) : null;
  return {
    store, analyzer, resolver, stockEngine,
    inventoryCollector: (repo, sha) => resolver.inventory(sha),
    semanticCollector: analyzer ? (repo, inventory) => resolver.semantic(inventory) : null,
    semanticFlowCollector: analyzer ? (repo, resolution) => semanticFlow(repo, resolution, analyzer, new Map(), { resolver }) : null,
    semanticIdentity: analyzer ? SEMANTIC_IDENTITY : null,
    stats() {
      return {
        fact_store: { ...store.stats, kind: store.kind },
        analyzer: analyzer ? { ...analyzer.stats, max_worker_rss_kib: analyzer.stats.max_worker_rss_kib } : null,
        resolver: { ...resolver.stats },
      };
    },
    close() { store.close(); },
  };
}
