import type { ProviderInfoV3 } from '@/generated/protocol/coding-agent/agent-coding-agent-providers/v3';
import type {
  CapabilityReasonCode,
  CodingAgentOperation,
  ControlTransport,
  OperationCapability,
  RuntimeStatusEntryV2,
} from '@/generated/protocol/coding-agent/agent-coding-agent-status/v2';

const FALLBACK_PROVIDER_LABELS: Record<string, string> = {
  'claude-code': 'Claude Code',
  claude: 'Claude Code',
  codex: 'Codex',
  agy: 'Antigravity CLI',
};

const OPERATION_LABELS: Record<CodingAgentOperation, string> = {
  providers: 'Providers',
  status: 'Status',
  conversations: 'History',
  messages: 'Transcript',
  changes: 'Live changes',
  permissions: 'Permissions',
  enter_new: 'New native runtime',
  enter_resume: 'Resume conversation',
  submit_text: 'Send message',
  submit_image: 'Image attachments',
  submit_file: 'File attachments',
  cancel: 'Stop turn',
  exit: 'Exit native control',
  permission_respond: 'Permission decisions',
  receipt_lookup: 'Receipt lookup',
  events_subscribe: 'Event stream',
};

const REASON_LABELS: Record<CapabilityReasonCode, string> = {
  ready: 'Ready',
  not_authorized: 'Not authorized to control this runtime',
  control_lease_required: 'Control lease required',
  runtime_not_running: 'No live native runtime in this Session',
  runtime_busy: 'Runtime is currently working',
  runtime_waiting_permission: 'Waiting for a permission decision',
  manual_observe_only: 'Observe-only: manually started CLI cannot accept native mutations',
  provider_affordance_unsupported: 'Not supported by this provider runtime',
  provider_affordance_unknown: 'Support could not be verified for this runtime',
  binding_unverified: 'Session conversation binding is not verified',
  binding_stale: 'Session binding is stale; refresh status',
  disconnected: 'Disconnected — last known transcript is read-only',
  pending_indeterminate_receipt: 'Previous send status is unconfirmed; check receipt before resending',
  no_active_turn: 'No active turn to stop',
  unknown: 'Unavailable',
};

export function operationLabel(operation: CodingAgentOperation): string {
  return OPERATION_LABELS[operation];
}

export function operationCapability(
  capabilities: readonly OperationCapability[],
  operation: CodingAgentOperation,
): OperationCapability | undefined {
  return capabilities.find((cap) => cap.operation === operation);
}

export function isOperationAvailable(
  capabilities: readonly OperationCapability[],
  operation: CodingAgentOperation,
): boolean {
  return operationCapability(capabilities, operation)?.availability === 'available';
}

export function describeOperationReason(
  capability: OperationCapability | undefined,
  fallback = 'Unavailable for this runtime',
): string {
  if (!capability) {
    return fallback;
  }
  const detail = capability.reason_detail?.trim();
  if (detail) {
    return detail;
  }
  return REASON_LABELS[capability.reason_code] ?? fallback;
}

export function isObserveOnlyStatus(entry: RuntimeStatusEntryV2 | null): boolean {
  if (!entry) {
    return false;
  }
  return entry.control_mode === 'manual_observe_only' || entry.control_mode === 'detached';
}

export function providerDisplayName(
  providerId: string | null | undefined,
  providers: readonly ProviderInfoV3[],
): string {
  if (!providerId) {
    return 'Coding Agent';
  }
  const matched = providers.find((item) => item.provider_id === providerId);
  if (matched?.display_name) {
    return matched.display_name;
  }
  return FALLBACK_PROVIDER_LABELS[providerId] ?? providerId;
}

export function lifecycleLabel(state: RuntimeStatusEntryV2['state'] | undefined): string {
  switch (state) {
    case 'working':
      return 'Working';
    case 'waiting_input':
      return 'Waiting for input';
    case 'idle':
      return 'Idle';
    case 'offline':
      return 'Offline';
    default:
      return 'Unknown';
  }
}

export function permissionActionBlockedReason(
  online: boolean,
  entry: RuntimeStatusEntryV2 | null,
): string | null {
  if (!online) {
    return 'Disconnected — last known permission request is read-only.';
  }
  if (!entry) {
    return 'Waiting for verified runtime status before enabling permission decisions.';
  }
  if (isObserveOnlyStatus(entry)) {
    const cap = operationCapability(entry.capabilities, 'permission_respond');
    return describeOperationReason(
      cap,
      'Observe-only runtime: respond directly in the Terminal.',
    );
  }
  if (!isOperationAvailable(entry.capabilities, 'permission_respond')) {
    const cap = operationCapability(entry.capabilities, 'permission_respond');
    return describeOperationReason(cap, 'Permission decisions are not authorized here.');
  }
  return null;
}

export function transportLabel(
  transport: ControlTransport | null | undefined,
): string | null {
  switch (transport) {
    case 'managed_pty':
      return 'Managed PTY';
    case 'native_acp':
      return 'Headless ACP';
    case 'native_app_server':
      return 'App Server';
    case 'native_stream_json':
      return 'Headless stream';
    case 'observed_pty':
      return 'Observed PTY';
    case 'observation_only':
      return 'Manual TUI';
    default:
      return null;
  }
}

export function hasVisibleTerminalSurface(entry: RuntimeStatusEntryV2 | null): boolean {
  if (!entry) {
    return true;
  }
  if (
    entry.control_mode === 'manual_observe_only' ||
    operationCapability(entry.capabilities, 'submit_text')?.reason_code === 'manual_observe_only'
  ) {
    return true;
  }
  return entry.control_transport !== 'native_acp' && entry.control_transport !== 'native_stream_json';
}

export function composerReadOnlyReason(
  online: boolean,
  viewMode: 'bound' | 'history',
  entry: RuntimeStatusEntryV2 | null,
  hasIndeterminateCommand: boolean,
): string | null {
  if (viewMode === 'history') {
    return 'Historic conversation — read-only. Return to the live binding or Terminal to act.';
  }
  if (!online) {
    return 'Disconnected — last known transcript is read-only. Mutations are disabled until reconnected.';
  }
  if (hasIndeterminateCommand) {
    return 'Previous send outcome is uncertain. Check its receipt before sending another message.';
  }
  if (!entry) {
    return 'Waiting for verified Session runtime status.';
  }
  if (isObserveOnlyStatus(entry)) {
    const submitCap = operationCapability(entry.capabilities, 'submit_text');
    return describeOperationReason(
      submitCap,
      'Observe-only runtime: this CLI was not launched with native control. Return to Terminal to interact.',
    );
  }
  if (entry.state === 'waiting_input') {
    if (entry.waiting_reason === 'auth') {
      return 'Authentication required in the Terminal before sending messages.';
    }
    if (entry.waiting_reason === 'startup_prompt') {
      return 'Startup prompt waiting in the Terminal (e.g. workspace trust). Confirm in Terminal first.';
    }
  }
  const allowUnboundInitialManagedPty =
    entry.control_mode === 'native_managed' &&
    entry.control_transport === 'managed_pty' &&
    entry.binding.state === 'unbound' &&
    entry.state === 'idle' &&
    isOperationAvailable(entry.capabilities, 'submit_text');
  if (entry.binding.state !== 'verified' && !allowUnboundInitialManagedPty) {
    return entry.binding.reason?.trim() || 'No verified conversation binding for this Session.';
  }
  const submitCap = operationCapability(entry.capabilities, 'submit_text');
  if (!submitCap || submitCap.availability !== 'available') {
    return describeOperationReason(
      submitCap,
      'Native message submission is currently unavailable for this runtime.',
    );
  }
  return null;
}
