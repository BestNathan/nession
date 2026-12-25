import { ShieldAlert, ShieldCheck, ShieldOff } from 'lucide-react';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { cn } from '@/shared/lib/utils';
import type {
  ChromeAuthDecision,
  ChromeAuthRequestView,
  ChromeAuthStatusResponseV1,
  ChromeOriginPolicyView,
  ChromeRemoteReadiness,
} from '../contracts';
import {
  CHROME_BTN_SM,
  CHROME_GAP_1,
  CHROME_GAP_2,
  CHROME_GAP_3,
  CHROME_ICON_SM,
  CHROME_PAD_COMPACT,
  CHROME_PAD_ROW,
  CHROME_RADIUS_SURFACE,
  CHROME_TEXT_CAPTION,
  CHROME_TEXT_CODE,
  CHROME_TEXT_METADATA,
  CHROME_TEXT_PRIMARY,
} from './chromeStyles';

export interface ChromeAuthPanelProps {
  authStatus: ChromeAuthStatusResponseV1 | null;
  unsupported: boolean;
  busy: boolean;
  onDecide: (req: ChromeAuthRequestView, decision: ChromeAuthDecision) => void;
  onRevokeOrigin: (origin: string | null) => void;
}

const READINESS_META: Record<
  ChromeRemoteReadiness,
  { label: string; variant: 'default' | 'secondary' | 'outline' | 'destructive'; detail: string }
> = {
  ready: {
    label: 'Remote ready',
    variant: 'default',
    detail: 'Background owned tabs are allowed within approved origins. Existing personal tabs stay private.',
  },
  local_setup_required: {
    label: 'Local setup required',
    variant: 'destructive',
    detail: 'Required Chrome extension permissions are missing on the local profile.',
  },
  manual_only: {
    label: 'Manual sharing only',
    variant: 'secondary',
    detail: 'Enable "Allow AI to use this browser remotely" in the local Chrome extension popup to permit background tabs.',
  },
  offline: {
    label: 'Offline',
    variant: 'outline',
    detail: 'Reconnect the local Chrome profile to check remote authorization status.',
  },
  unpaired: {
    label: 'Unpaired',
    variant: 'outline',
    detail: 'Pair the local Chrome extension before authorizing remote origins.',
  },
  unsupported: {
    label: 'Unsupported',
    variant: 'outline',
    detail: 'This Agent or Chrome extension does not support browser-level remote authorization yet.',
  },
};

function formatScope(scope: string): string {
  return scope.replace(/_/g, ' ');
}

function PendingRequestCard({
  req,
  busy,
  onDecide,
}: {
  req: ChromeAuthRequestView;
  busy: boolean;
  onDecide: (req: ChromeAuthRequestView, decision: ChromeAuthDecision) => void;
}) {
  return (
    <div
      data-testid={`chrome-auth-request-${req.auth_request_id}`}
      className={cn('flex flex-col border border-border bg-background', CHROME_GAP_2, CHROME_PAD_COMPACT, CHROME_RADIUS_SURFACE)}
    >
      <div className={cn('flex flex-wrap items-center justify-between', CHROME_GAP_2)}>
        <div className={cn('min-w-0 flex-1 flex flex-col', CHROME_GAP_1)}>
          <span className={cn('truncate text-foreground', CHROME_TEXT_CODE)}>{req.origin}</span>
          <span className={cn('text-muted-foreground', CHROME_TEXT_METADATA)}>
            {req.purpose} · {formatScope(req.scope)} · Task {req.task_id}
          </span>
        </div>
        <div className={cn('flex flex-wrap items-center', CHROME_GAP_1)}>
          <Button type="button" size="sm" className={CHROME_BTN_SM} disabled={busy}
            data-testid={`chrome-auth-allow-once-${req.auth_request_id}`} onClick={() => onDecide(req, 'allow_once')}>
            Allow once
          </Button>
          <Button type="button" variant="secondary" size="sm" className={CHROME_BTN_SM} disabled={busy}
            data-testid={`chrome-auth-always-allow-${req.auth_request_id}`} onClick={() => onDecide(req, 'always_allow')}>
            Always allow
          </Button>
          <Button type="button" variant="outline" size="sm" className={CHROME_BTN_SM} disabled={busy}
            data-testid={`chrome-auth-deny-${req.auth_request_id}`} onClick={() => onDecide(req, 'deny')}>
            Deny
          </Button>
        </div>
      </div>
    </div>
  );
}

function OriginPolicyRow({
  policy,
  busy,
  onRevoke,
}: {
  policy: ChromeOriginPolicyView;
  busy: boolean;
  onRevoke: (origin: string) => void;
}) {
  return (
    <li
      data-testid={`chrome-auth-policy-${policy.origin}`}
      className={cn('flex flex-wrap items-center justify-between border border-border bg-background', CHROME_GAP_2, CHROME_PAD_COMPACT, CHROME_RADIUS_SURFACE)}
    >
      <div className={cn('min-w-0 flex items-center', CHROME_GAP_2)}>
        <span className={cn('truncate text-foreground', CHROME_TEXT_CODE)}>{policy.origin}</span>
        <Badge variant="outline">{formatScope(policy.scope)}</Badge>
      </div>
      <Button type="button" variant="outline" size="sm" className={CHROME_BTN_SM} disabled={busy}
        data-testid={`chrome-auth-revoke-${policy.origin}`} onClick={() => onRevoke(policy.origin)}>
        Revoke
      </Button>
    </li>
  );
}

export function ChromeAuthPanel({ authStatus, unsupported, busy, onDecide, onRevokeOrigin }: ChromeAuthPanelProps) {
  const readiness: ChromeRemoteReadiness = unsupported
    ? 'unsupported'
    : (authStatus?.remote_control?.readiness ?? 'unsupported');
  const meta = READINESS_META[readiness];
  const pending = (authStatus?.requests ?? []).filter((r) => r.status === 'pending');
  const policies = (authStatus?.policies ?? []).filter((p) => p.decision === 'always_allow');
  const audit = authStatus?.audit ?? [];
  const rc = authStatus?.remote_control ?? null;
  const StatusIcon = readiness === 'ready' ? ShieldCheck : readiness === 'local_setup_required' ? ShieldAlert : ShieldOff;

  return (
    <section
      data-testid="chrome-auth-panel"
      aria-label="Remote browser authorization"
      className={cn('flex flex-col border border-border bg-card', CHROME_GAP_2, CHROME_PAD_ROW, CHROME_RADIUS_SURFACE)}
    >
      <div className={cn('flex flex-wrap items-center justify-between', CHROME_GAP_2)}>
        <div className={cn('flex flex-wrap items-center', CHROME_GAP_2)}>
          <StatusIcon className={cn(CHROME_ICON_SM, 'text-foreground')} />
          <span className={cn('text-foreground', CHROME_TEXT_PRIMARY)}>Remote browser authorization</span>
          <Badge data-testid="chrome-auth-readiness" variant={meta.variant}>{meta.label}</Badge>
          {rc?.default_profile ? <Badge variant="secondary">Default profile</Badge> : null}
          {rc ? <span className={cn('text-muted-foreground', CHROME_TEXT_CAPTION)}>Owned tabs: {rc.owned_tab_count}</span> : null}
        </div>
        {policies.length > 0 ? (
          <Button type="button" variant="outline" size="sm" className={CHROME_BTN_SM} disabled={busy}
            data-testid="chrome-auth-revoke-all" onClick={() => onRevokeOrigin(null)}>
            Revoke all origins
          </Button>
        ) : null}
      </div>
      <p className={cn('text-muted-foreground', CHROME_TEXT_METADATA)}>{meta.detail}</p>
      {pending.length > 0 ? (
        <div data-testid="chrome-auth-pending-list" className={cn('flex flex-col', CHROME_GAP_2)}>
          {pending.map((req) => <PendingRequestCard key={req.auth_request_id} req={req} busy={busy} onDecide={onDecide} />)}
        </div>
      ) : null}
      {policies.length > 0 ? (
        <div data-testid="chrome-auth-policies-list" className={cn('flex flex-col', CHROME_GAP_1)}>
          <span className={cn('text-muted-foreground', CHROME_TEXT_CAPTION)}>Persistent origin policies</span>
          <ul className={cn('flex flex-col', CHROME_GAP_1)}>
            {policies.map((policy) => <OriginPolicyRow key={policy.policy_id} policy={policy} busy={busy} onRevoke={onRevokeOrigin} />)}
          </ul>
        </div>
      ) : null}
      {audit.length > 0 ? (
        <p data-testid="chrome-auth-audit-summary" className={cn('text-muted-foreground', CHROME_TEXT_CAPTION)}>
          Recent authorization events: {audit.length}
        </p>
      ) : null}
      {pending.length === 0 && policies.length === 0 && readiness === 'ready' ? (
        <p className={cn('text-muted-foreground', CHROME_TEXT_CAPTION)}>No active origin policies or pending requests.</p>
      ) : null}
      <div className={cn('flex items-center', CHROME_GAP_3)}>
        <span className={cn('text-muted-foreground', CHROME_TEXT_CAPTION)}>
          Existing unshared tabs are never listed or exposed here.
        </span>
      </div>
    </section>
  );
}
