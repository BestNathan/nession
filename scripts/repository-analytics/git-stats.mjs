// Process-wide Git subprocess accounting. The benchmark reports actual
// subprocess and stdout byte counts instead of inferring them from source.
export const gitStats = { calls: 0, stdout_bytes: 0, max_stdout_bytes: 0 };

export function recordGitCall(result) {
  const bytes = Buffer.isBuffer(result) ? result.length : typeof result === 'string' ? Buffer.byteLength(result) : 0;
  gitStats.calls++;
  gitStats.stdout_bytes += bytes;
  if (bytes > gitStats.max_stdout_bytes) gitStats.max_stdout_bytes = bytes;
  return result;
}

export function resetGitStats() {
  gitStats.calls = 0;
  gitStats.stdout_bytes = 0;
  gitStats.max_stdout_bytes = 0;
}

export function gitStatsSnapshot() {
  return { ...gitStats };
}
