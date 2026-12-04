// Thin compatibility entrypoint over the unified FactResolver. Production
// daily collection passes a persistent store; local fixtures can pass a plain
// parser function and a Map, which is adapted to the same resolver.
import { createFactResolver } from './fact-resolver.mjs';
import { mapSyntaxStore } from './fact-store.mjs';

export function collectSemantic(cwd, inventory, parse, cache = new Map(), { store = null } = {}) {
  if (!parse && !store) throw Error('a syntax analyzer or Fact Store is required');
  const resolver = createFactResolver({ cwd, store: store ?? mapSyntaxStore(cache), analyzer: parse });
  return resolver.semantic(inventory);
}
