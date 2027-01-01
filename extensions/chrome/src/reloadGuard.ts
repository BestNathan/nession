import { isUuid, label } from "./messages";

export const RELOAD_COOLDOWN_MS = 30_000;
export const LAST_RELOAD_ATTEMPT_KEY = "last_reload_attempt";

export type LastReloadAttempt = {
  request_id: string;
  from_version: string;
  target_version: string;
  attempted_at_ms: number;
};

export type ReloadExtensionMessage = {
  type: "reload_extension";
  request_id: string;
  target_version: string;
  target_commit?: string;
  expected_extension_id: string;
};

export type ReloadDecision =
  | { allow: true; record: LastReloadAttempt }
  | {
      allow: false;
      reason:
        | "invalid_payload"
        | "extension_id_mismatch"
        | "duplicate_request_id"
        | "cooldown_active";
      manualHint?: string;
    };

export function isValidExtensionId(value: unknown): value is string {
  return typeof value === "string" && /^[a-p]{32}$/.test(value);
}

export function parseLastReloadAttempt(value: unknown): LastReloadAttempt | undefined {
  if (!value || typeof value !== "object" || Array.isArray(value)) return undefined;
  const record = value as Record<string, unknown>;
  if (
    !isUuid(record.request_id) ||
    !label(record.from_version, 64) ||
    !label(record.target_version, 64) ||
    typeof record.attempted_at_ms !== "number" ||
    !Number.isFinite(record.attempted_at_ms) ||
    record.attempted_at_ms < 0
  ) {
    return undefined;
  }
  return {
    request_id: record.request_id,
    from_version: record.from_version,
    target_version: record.target_version,
    attempted_at_ms: record.attempted_at_ms,
  };
}

function formatManualReloadHint(targetVersion: string, currentVersion: string): string {
  return `Automatic reload to v${targetVersion} did not update this extension (still running v${currentVersion}). Reload manually in chrome://extensions.`;
}

export function evaluateReloadAttempt(input: {
  message: unknown;
  currentExtensionId: string;
  currentVersion: string;
  previous: unknown;
  nowMs: number;
}): ReloadDecision {
  const { message, currentExtensionId, currentVersion, previous, nowMs } = input;
  if (!message || typeof message !== "object" || Array.isArray(message)) {
    return { allow: false, reason: "invalid_payload" };
  }
  const msg = message as Record<string, unknown>;
  if (
    msg.type !== "reload_extension" ||
    !isUuid(msg.request_id) ||
    !label(msg.target_version, 64) ||
    (msg.target_commit !== undefined && !label(msg.target_commit, 64)) ||
    !isValidExtensionId(msg.expected_extension_id)
  ) {
    return { allow: false, reason: "invalid_payload" };
  }
  if (msg.expected_extension_id !== currentExtensionId) {
    return { allow: false, reason: "extension_id_mismatch" };
  }
  const prev = parseLastReloadAttempt(previous);
  if (prev?.request_id === msg.request_id) {
    return { allow: false, reason: "duplicate_request_id" };
  }
  if (
    prev &&
    prev.from_version === currentVersion &&
    prev.target_version === msg.target_version &&
    nowMs - prev.attempted_at_ms < RELOAD_COOLDOWN_MS
  ) {
    return {
      allow: false,
      reason: "cooldown_active",
      manualHint: formatManualReloadHint(msg.target_version, currentVersion),
    };
  }
  return {
    allow: true,
    record: {
      request_id: msg.request_id,
      from_version: currentVersion,
      target_version: msg.target_version,
      attempted_at_ms: nowMs,
    },
  };
}

export function deriveStartupManualReloadHint(
  previous: unknown,
  currentVersion: string,
  nowMs: number,
): string | undefined {
  const prev = parseLastReloadAttempt(previous);
  if (!prev) return undefined;
  if (
    prev.from_version === currentVersion &&
    prev.target_version !== currentVersion &&
    nowMs - prev.attempted_at_ms < RELOAD_COOLDOWN_MS
  ) {
    return formatManualReloadHint(prev.target_version, currentVersion);
  }
  return undefined;
}
