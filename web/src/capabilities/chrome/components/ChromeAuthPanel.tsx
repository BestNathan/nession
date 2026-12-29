import { ShieldAlert, ShieldCheck, ShieldOff } from 'lucide-react';
import { Badge } from '@/components/ui/badge';
import { cn } from '@/shared/lib/utils';
import type { ChromeAuthStatusResponseV1, ChromeRemoteReadiness } from '../contracts';
import {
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
}

const READINESS_META: Record<
  ChromeRemoteReadiness,
  { label: string; variant: 'default' | 'secondary' | 'outline' | 'destructive'; detail: string }
> = {
  ready: {
    label: 'Remote ready',
    variant: 'default',
    detail: 'Remote access is enabled in the local Chrome extension popup. Existing personal tabs stay private.',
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
    detail: 'Reconnect the local Chrome profile to check remote access status.',
  },
  unpaired: {
    label: 'Unpaired',
    variant: 'outline',
    detail: 'Pair the local Chrome extension before using remote background tabs.',
  },
  unsupported: {
    label: 'Unsupported',
    variant: 'outline',
    detail: 'This Agent or Chrome extension does not support remote background access status yet.',
  },
};

export function ChromeAuthPanel({ authStatus, unsupported }: ChromeAuthPanelProps) {
  const readiness: ChromeRemoteReadiness = unsupported
    ? 'unsupported'
    : (authStatus?.remote_control?.readiness ?? 'unsupported');
  const meta = READINESS_META[readiness];
  const rc = authStatus?.remote_control ?? null;
  const allowlistEnabled = rc?.domain_allowlist_enabled ?? false;
  const allowedDomains = rc?.allowed_domains ?? [];
  const StatusIcon = readiness === 'ready' ? ShieldCheck : readiness === 'local_setup_required' ? ShieldAlert : ShieldOff;

  return (
    <section
      data-testid="chrome-auth-panel"
      aria-label="Remote browser access"
      className={cn('flex flex-col border border-border bg-card', CHROME_GAP_2, CHROME_PAD_ROW, CHROME_RADIUS_SURFACE)}
    >
      <div className={cn('flex flex-wrap items-center justify-between', CHROME_GAP_2)}>
        <div className={cn('flex flex-wrap items-center', CHROME_GAP_2)}>
          <StatusIcon className={cn(CHROME_ICON_SM, 'text-foreground')} />
          <span className={cn('text-foreground', CHROME_TEXT_PRIMARY)}>Remote browser access</span>
          <Badge data-testid="chrome-auth-readiness" variant={meta.variant}>{meta.label}</Badge>
          {rc?.default_profile ? <Badge data-testid="chrome-auth-default-profile" variant="secondary">Default profile</Badge> : null}
          {rc ? <span data-testid="chrome-auth-owned-tabs" className={cn('text-muted-foreground', CHROME_TEXT_CAPTION)}>Owned tabs: {rc.owned_tab_count}</span> : null}
        </div>
      </div>
      <p className={cn('text-muted-foreground', CHROME_TEXT_METADATA)}>{meta.detail}</p>
      {rc ? (
        <div data-testid="chrome-auth-allowlist" className={cn('flex flex-col border border-border bg-background', CHROME_GAP_1, CHROME_PAD_COMPACT, CHROME_RADIUS_SURFACE)}>
          <div className={cn('flex flex-wrap items-center', CHROME_GAP_2)}>
            <span className={cn('text-muted-foreground', CHROME_TEXT_CAPTION)}>Domain allowlist</span>
            <Badge data-testid="chrome-auth-allowlist-mode" variant={allowlistEnabled ? 'secondary' : 'outline'}>
              {allowlistEnabled ? 'Allowed domains only' : 'All http/https domains allowed'}
            </Badge>
          </div>
          {allowlistEnabled ? (
            allowedDomains.length > 0 ? (
              <ul data-testid="chrome-auth-allowed-domains" className={cn('flex flex-wrap items-center', CHROME_GAP_1)}>
                {allowedDomains.map((domain) => (
                  <li key={domain}>
                    <Badge variant="outline" className={CHROME_TEXT_CODE}>{domain}</Badge>
                  </li>
                ))}
              </ul>
            ) : (
              <p data-testid="chrome-auth-allowlist-empty" className={cn('text-muted-foreground', CHROME_TEXT_CAPTION)}>
                No allowed domains configured. All remote background navigation is blocked.
              </p>
            )
          ) : null}
        </div>
      ) : null}
      <div className={cn('flex items-center', CHROME_GAP_3)}>
        <span className={cn('text-muted-foreground', CHROME_TEXT_CAPTION)}>
          Manage remote access and allowed domains in the local Chrome extension popup. Existing unshared tabs are never listed or exposed here.
        </span>
      </div>
    </section>
  );
}
