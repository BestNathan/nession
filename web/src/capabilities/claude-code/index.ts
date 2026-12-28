export { ClaudeCodePlugin, claudeCodeApi } from './ClaudeCodePlugin';
export type {
  ClaudeCodeListRequest,
  ClaudeCodeListResponse,
  ClaudeCodeReadRequest,
  ClaudeCodeReadResponse,
} from './types';

/** What this capability contributes to the shell: its presence state and view. */
export {
  CLAUDE_CODE_ID,
  CLAUDE_CODE_TITLE,
  CLAUDE_CODE_SHORT_TITLE,
} from './identity';
export {
  claudeCodeConversation,
  claudeCodeProjection,
  claudeCodeView,
  isClaudeCodeCommand,
  resolveClaudeCodeState,
} from './contribution';
export { claudeCodeReferenceContribution } from './referenceContribution';
export {
  formatClaudeConfigFocus,
  matchClaudeConfigPath,
  parseClaudeConfigFocus,
  summarizeClaudeConfigContent,
  type ClaudeConfigFocusScope,
  type ClaudeConfigFocusTarget,
  type ClaudeConfigSection,
  type ClaudeConfigSectionSummary,
} from './model/configFocus';
