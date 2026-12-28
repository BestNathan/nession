import { useState } from 'react';
import { Copy, SlidersHorizontal } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { chromeMonoRole, chromeSansRole } from '@/shared/typography/chromeRoles';
import { cn } from '@/shared/lib/utils';
import type { ReferenceViewProps } from '@/product/terminal/reference';
import { CLAUDE_CODE_ID } from '../identity';
import {
  formatClaudeConfigFocus,
  summarizeClaudeConfigContent,
  type ClaudeConfigFocusScope,
  type ClaudeConfigSection,
  type ClaudeConfigSectionSummary,
} from '../model/configFocus';

export interface ClaudeMatchData {
  readonly rawPath: string;
  readonly normalizedPath: string;
  readonly configScope: ClaudeConfigFocusScope;
  readonly relativePath: string;
  readonly label: string;
}

export interface ClaudeResolvedData {
  readonly available: boolean;
  readonly reason?: string;
  readonly sections: readonly ClaudeConfigSectionSummary[];
}

const DEFAULT_SECTIONS = summarizeClaudeConfigContent('{}');

function isClaudeMatchData(value: unknown): value is ClaudeMatchData {
  return Boolean(value && typeof value === 'object' && 'configScope' in value && 'relativePath' in value);
}

function isClaudeResolvedData(value: unknown): value is ClaudeResolvedData {
  return Boolean(value && typeof value === 'object' && 'available' in value && 'sections' in value);
}

export function ClaudeReferenceView({
  match,
  loading,
  error,
  data,
  actions,
}: ReferenceViewProps<unknown>) {
  const [selectedSection, setSelectedSection] = useState<ClaudeConfigSection>('permissions');
  const payload = isClaudeMatchData(match.data) ? match.data : null;
  const resolved = isClaudeResolvedData(data) ? data : null;
  const sections = resolved?.sections ?? DEFAULT_SECTIONS;
  const activeSummary = sections.find((s) => s.section === selectedSection) ?? sections[0]!;
  const scopeLabel = payload?.configScope === 'global' ? 'User' : 'Project';

  return (
    <div className="flex flex-col gap-[var(--nession-shell-space-3)]" data-testid="reference-view-claude-code">
      <div className="flex flex-col gap-[var(--nession-shell-space-1)]">
        <div className="flex items-center justify-between gap-[var(--nession-shell-space-2)]">
          <span className={cn('text-foreground', chromeSansRole('primary'))}>
            Claude {payload?.label ?? 'Configuration'}
          </span>
          <span className={cn('rounded-[var(--nession-radius-control)] border border-border bg-muted px-[var(--nession-shell-space-2)] py-[var(--nession-shell-space-1)] text-muted-foreground', chromeSansRole('metadata'))}>
            Scope · {scopeLabel}
          </span>
        </div>
        <p className={cn('break-all text-muted-foreground', chromeMonoRole('secondary'))}>
          {payload?.rawPath ?? ''}
        </p>
      </div>

      {error || (resolved && !resolved.available) ? (
        <p
          role="alert"
          data-testid="reference-claude-error"
          className={cn(
            'rounded-[var(--nession-radius-control)] border border-border bg-muted px-[var(--nession-shell-space-2)] py-[var(--nession-shell-space-2)] text-foreground',
            chromeSansRole('secondary'),
          )}
        >
          {error ?? resolved?.reason ?? 'Claude Code configuration is unavailable.'}
        </p>
      ) : null}

      <div className="grid grid-cols-2 gap-[var(--nession-shell-space-2)]" role="group" aria-label="Configuration sections">
        {sections.map((item) => {
          const selected = item.section === selectedSection;
          return (
            <button
              key={item.section}
              type="button"
              aria-pressed={selected}
              data-testid={`reference-claude-section-${item.section}`}
              onClick={() => setSelectedSection(item.section)}
              className={cn(
                'flex flex-col rounded-[var(--nession-radius-control)] border px-[var(--nession-shell-space-2)] py-[var(--nession-shell-space-2)] text-left transition-colors',
                'focus-visible:outline-solid focus-visible:outline-[length:var(--nession-focus-ring-width)] focus-visible:outline-ring',
                selected
                  ? 'border-foreground bg-accent text-accent-foreground'
                  : 'border-border bg-background text-foreground hover:bg-accent/50',
              )}
            >
              <span className={chromeSansRole('secondary')}>{item.label}</span>
              <span className={cn('text-muted-foreground', chromeSansRole('metadata'))}>{item.description}</span>
            </button>
          );
        })}
      </div>

      <p data-testid="reference-claude-section-detail" className={cn('text-muted-foreground', chromeSansRole('metadata'))}>
        {activeSummary.detail}
      </p>

      <div className="flex flex-wrap gap-[var(--nession-shell-space-2)]">
        <Button
          type="button"
          size="sm"
          disabled={!payload || loading || (resolved !== null && !resolved.available)}
          data-testid="reference-claude-open"
          onClick={() => {
            if (!payload) { return; }
            actions.openWorkspace({
              capabilityId: CLAUDE_CODE_ID,
              resourceId: formatClaudeConfigFocus({
                scope: payload.configScope,
                path: payload.relativePath,
                section: selectedSection,
              }),
            });
          }}
        >
          <SlidersHorizontal className="size-[length:var(--nession-icon-sm)]" />
          Open {activeSummary.label}
        </Button>
        <Button
          type="button"
          size="sm"
          variant="outline"
          disabled={!payload?.rawPath}
          onClick={() => {
            if (!payload) { return; }
            void actions.copy(payload.rawPath);
          }}
        >
          <Copy className="size-[length:var(--nession-icon-sm)]" />
          Copy path
        </Button>
      </div>
    </div>
  );
}
