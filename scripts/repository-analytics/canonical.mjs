import { createHash } from 'node:crypto';

// Canonical JSON is the single serialization owner for payload digests and
// Fact Store keys. Object insertion order never changes the digest; array
// order and values always do.
export function canonicalJson(value) {
  if (value === null || typeof value === 'string' || typeof value === 'boolean') return JSON.stringify(value);
  if (typeof value === 'number' && Number.isSafeInteger(value)) return JSON.stringify(value);
  if (Array.isArray(value)) return '[' + value.map(canonicalJson).join(',') + ']';
  if (value && typeof value === 'object' && Object.getPrototypeOf(value) === Object.prototype) return '{' + Object.keys(value).sort().map(key => JSON.stringify(key) + ':' + canonicalJson(value[key])).join(',') + '}';
  throw Error('unsupported canonical JSON value');
}

export function payloadDigest(payload) {
  return createHash('sha256').update(canonicalJson(payload)).digest('hex');
}
