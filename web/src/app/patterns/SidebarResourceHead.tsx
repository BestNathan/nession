import type { ReactNode } from 'react';
import { ChevronRight, MoreHorizontal, type LucideIcon } from 'lucide-react';
import { shellIconFocusClass, shellMotionClass } from '@/app/shellStyles';
import { cn } from '@/shared/lib/utils';
import { chromeSansRole } from '@/shared/typography/chromeRoles';

import { Button } from '@/components/ui/button';
import { DropdownMenu, DropdownMenuContent, DropdownMenuTrigger } from '@/components/ui/dropdown-menu';

const sidebarResourceActionClass =
  'size-[length:var(--nession-control-sm)] min-h-0 min-w-0 px-0 text-muted-foreground hover:text-foreground md:min-h-0 max-lg:size-[length:var(--nession-projects-actions-touch-size)]';

export function SidebarResourceMenu({ label, testId, children }: { label: string; testId: string; children: ReactNode }) {
  return (
    <DropdownMenu>
      <DropdownMenuTrigger render={(
        <Button type="button" variant="ghost" size="icon-sm" aria-label={label} title={label}
          data-testid={testId} className={sidebarResourceActionClass} />
      )}>
        <MoreHorizontal aria-hidden className="size-[length:var(--nession-icon-sm)]" />
      </DropdownMenuTrigger>
      <DropdownMenuContent align="end" className="w-max whitespace-nowrap">{children}</DropdownMenuContent>
    </DropdownMenu>
  );
}

interface SidebarResourceHeadProps {
  icon: LucideIcon;
  label: string;
  count: number;
  summary?: ReactNode;
  badge?: ReactNode;
  actions: ReactNode;
  toggleId: string;
  panelId: string;
  open: boolean;
  onToggle: () => void;
  accessibleLabel?: string;
}

export function SidebarResourceHead({
  icon, label, count, summary, badge, actions, toggleId, panelId, open, onToggle, accessibleLabel,
}: SidebarResourceHeadProps) {
  const Icon = icon;
  return (
    <div className="grid shrink-0 grid-cols-[minmax(0,1fr)_auto_auto] items-center">
      {/* The label and chevron share one focus target. Actions sit above it as sibling buttons. */}
      <button
        type="button"
        data-testid={toggleId}
        aria-expanded={open}
        aria-controls={panelId}
        aria-label={accessibleLabel ?? `${label}. ${count}`}
        onClick={() => onToggle()}
        className={cn(
          'col-span-full row-start-1 grid min-h-[length:var(--nession-control-md)] grid-cols-subgrid items-center rounded-[var(--nession-radius-control)] text-left text-muted-foreground hover:bg-accent hover:text-accent-foreground max-lg:min-h-[length:var(--nession-projects-actions-touch-size)]',
          chromeSansRole('secondary'),
          shellIconFocusClass,
          shellMotionClass,
        )}
      >
        <span className="col-start-1 flex min-w-0 items-center gap-[var(--nession-shell-space-1)] pl-[var(--nession-shell-space-2)]">
          <Icon aria-hidden className="size-[length:var(--nession-icon-sm)] shrink-0" />
          <span className="truncate" title={label}>{label}</span>
          {summary}
          {badge}
        </span>
        <span className="col-start-3 grid h-full w-[length:var(--nession-control-md)] place-items-center max-lg:w-[length:var(--nession-projects-actions-touch-size)]">
          <ChevronRight aria-hidden className={cn('size-[length:var(--nession-icon-sm)]', open && 'rotate-90')} />
        </span>
      </button>
      <div className="z-10 col-start-2 row-start-1 flex items-center">{actions}</div>
    </div>
  );
}
