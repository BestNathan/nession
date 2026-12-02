// Bounded invocation compatibility for GitHub reruns that preserve an old
// workflow definition while the trusted harness is checked out from current
// main. The retired per-Issue collector commands are accepted-and-ignored so
// prepare can reach the canonical providers. This module never reads, writes
// or returns evidence; it is not a collection path.

const RETIRED_COMMAND_PREFIX = 'collect';

export function ignoreLegacyCollectorInvocation(command) {
  const value = String(command ?? '');
  if (value !== RETIRED_COMMAND_PREFIX &&
      !value.startsWith(RETIRED_COMMAND_PREFIX + '-')) return false;
  console.error('legacy evidence collector invocation accepted-and-ignored: ' + value);
  return true;
}
