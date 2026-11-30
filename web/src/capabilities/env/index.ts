export { EnvPlugin } from './EnvPlugin';
export { ENV_CAPABILITY_ID, envProjection } from './contribution';
export type {
  ActiveEnvFile,
  EnvChangedEvent,
  EnvDeleteResponse,
  EnvFileInfo,
  EnvFileRef,
  EnvGetResponse,
  EnvListResponse,
  EnvSource,
  EnvWriteResponse,
  SessionEnvActiveResponse,
  SessionEnvBindingProfileState,
  SessionEnvBindingResponse,
  SessionEnvBindingState,
  SessionEnvChangedEvent,
  SessionEnvEffectiveKey,
  SessionEnvEffectiveKeyAvailability,
  SessionEnvEffectiveKeyProvenance,
  SessionEnvEffectiveObservation,
  SessionEnvEffectiveResponse,
  SessionEnvObservedState,
  SessionEnvQueryResponse,
  SessionEnvResponse,
} from './types';

/**
 * App-level singleton — one env binding per WebSocketService lifetime.
 *
 * Defined in `envApi.ts` so capability hooks can use it without importing
 * this barrel.
 */
export { envApi } from './envApi';

// The presentation half of the capability, for the surfaces that compose it —
// the Attach/Create dialogs offer env files, the Workspace views render the
// context-first Environment surfaces (#1202). Exported here rather than
// reached by deep path so the capability stays free to move its own files
// (#801 acceptance criterion: capability cross-import goes through an
// explicit public API, not an arbitrary deep import). See
// `capabilities/files/index.ts` for the same note.
export { EnvFileMultiSelect } from './components/EnvFileMultiSelect';
export { EnvironmentNavigator } from './components/EnvironmentNavigator';
export { EnvProfileDetail } from './components/EnvProfileDetail';
export { EnvProfileEditor, type EnvProfileSaveInput } from './components/EnvProfileEditor';
export { BindingDraftView } from './components/BindingDraftView';
export { EnvironmentPeek } from './components/EnvironmentPeek';
export { EffectiveVariablesView } from './components/EffectiveVariablesView';
export { SessionEnvironmentView } from './components/SessionEnvironmentView';
export { SessionEnvironmentSummary } from './components/SessionEnvironmentSummary';
export { EnvImportDialog } from './components/EnvImportDialog';
export { EnvironmentGuardDialog } from './components/EnvironmentGuardDialog';
export {
  useEnvironmentProfiles,
  type EnvironmentProfiles,
} from './hooks/useEnvironmentProfiles';
export {
  useEnvironmentWorkspace,
  type EnvironmentWorkspace,
} from './hooks/useEnvironmentWorkspace';
export {
  useSessionEnvBinding,
  type SessionEnvBinding,
} from './hooks/useSessionEnvBinding';
export {
  useSessionEnvironment,
  type SessionEnvironment,
} from './hooks/useSessionEnvironment';
export {
  summarizeEnvironment,
  type EnvironmentSummary,
} from './model/environmentSummary';
export {
  editorTargetKey,
  type EditorTarget,
  type EnvironmentScreen,
  type EnvironmentView,
} from './hooks/useEnvironmentScreen';
export { refKey, sourceLabel } from './model/envRef';
export {
  bindingStatus,
  type BindingStatusView,
  type BindingTone,
} from './model/bindingStatus';
