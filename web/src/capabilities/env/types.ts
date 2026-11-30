export type EnvSource = 'server' | 'agent';

export interface EnvFileInfo {
  name: string;
  source: EnvSource;
  agent_id?: string;
  size: number;
  modified: number;
  var_count: number;
}

export interface EnvFileRef {
  name: string;
  source: EnvSource;
  agent_id?: string;
}

export interface EnvListResponse {
  files: EnvFileInfo[];
  error?: string;
}

export interface EnvGetResponse {
  success: boolean;
  content?: string;
  in_use_by?: string[];
  error?: string;
}

export interface EnvWriteResponse {
  success: boolean;
  exists?: boolean;
  error?: string;
  warnings?: string[];
  in_use_by?: string[];
  re_sourced?: string[];
  re_source_errors?: string[];
}

export interface EnvDeleteResponse {
  success: boolean;
  error?: string;
}

export interface ActiveEnvFile {
  name: string;
  source: EnvSource;
  agent_id?: string;
  phase: string;
}

export interface SessionEnvActiveResponse {
  active: ActiveEnvFile[];
}

export interface SessionEnvResponse {
  success: boolean;
  error?: string;
  warnings?: string[];
}

export interface SessionEnvQueryResponse {
  sourced_files: EnvFileRef[];
  error?: string;
}

/**
 * The observed half of a Session Environment Binding (#170). Values are never
 * on this wire: only the keys the binding manages and how far convergence got.
 */
export interface SessionEnvObservedState {
  applied_revision: number;
  /** in_sync | applying | pending_shell | unsupported_shell | error */
  status: string;
  profiles: EnvFileRef[];
  managed_keys: string[];
  shell?: string | null;
  shell_revision?: number | null;
  last_error?: string | null;
}

export interface SessionEnvBindingProfileState {
  profile: EnvFileRef;
  phase: string;
  content_hash?: string | null;
  /** The file changed since the Session materialized this revision. */
  outdated: boolean;
}

/** How an applied key's value is presented (#4711). */
export type SessionEnvEffectiveKeyAvailability =
  | 'available'
  | 'empty'
  | 'redacted'
  | 'absent'
  | 'error';

/** Where an applied key's value came from, as the Agent recorded it. */
export type SessionEnvEffectiveKeyProvenance = 'profile' | 'unknown';

/** One binding-managed key the Agent observed on the Session. */
export interface SessionEnvEffectiveKey {
  key: string;
  availability: SessionEnvEffectiveKeyAvailability;
  provenance: SessionEnvEffectiveKeyProvenance;
  /** The profile that last set the key, when the record proves it. */
  profile?: EnvFileRef | null;
  /**
   * Present only when the Agent's operator-configured allowlist permitted this
   * exact key and the caller asked for values. A redacted key never has one.
   */
  display_value?: string | null;
}

/**
 * The revision-consistent observation of one Session's applied environment.
 *
 * Only binding-managed keys appear. `bound: false` means no verified durable
 * record was read; `error` distinguishes damaged state from a Session that has
 * never had a binding.
 */
export interface SessionEnvEffectiveObservation {
  bound: boolean;
  applied_revision: number;
  observed_at: number;
  /** in_sync | applying | pending_shell | unsupported_shell | error | unbound */
  status: string;
  shell?: string | null;
  shell_revision?: number | null;
  keys: SessionEnvEffectiveKey[];
  error?: string | null;
}

export interface SessionEnvEffectiveResponse {
  session_id: string;
  success: boolean;
  effective?: SessionEnvEffectiveObservation | null;
  error?: string | null;
}

export interface SessionEnvBindingState {
  session_id: string;
  desired_revision: number;
  desired_profiles: SessionEnvBindingProfileState[];
  observed?: SessionEnvObservedState | null;
  error?: string | null;
}

/**
 * One Environment Profile identity changed (#4711). The notification carries
 * no content: consumers invalidate and re-read through the authorized file
 * APIs.
 */
export interface EnvChangedEvent {
  name: string;
  source: EnvSource;
  agent_id?: string | null;
}

/**
 * One Session Environment Binding convergence change (#4711). Identity,
 * revisions and coarse status only; re-read the Session-scoped units for the
 * binding and effective observation.
 */
export interface SessionEnvChangedEvent {
  session_id: string;
  desired_revision?: number | null;
  observed_revision?: number | null;
  status?: string | null;
}

export interface SessionEnvBindingResponse {
  success: boolean;
  binding?: SessionEnvBindingState | null;
  warnings: string[];
  error?: string | null;
  /**
   * A refusal that happened before any durable change. `revision_conflict`
   * means another writer advanced the binding since this tab read it; the
   * caller re-reads and retries.
   */
  refusal?: 'revision_conflict' | null;
}
