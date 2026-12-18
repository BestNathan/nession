import { readFileSync } from 'node:fs';

// Shared immutable explicit-dispatch data; the trusted shell also reads this JSON.
export const contract = Object.freeze(JSON.parse(readFileSync(
  new URL('../ci/chrome-linux-runtime/contract.json', import.meta.url))));
