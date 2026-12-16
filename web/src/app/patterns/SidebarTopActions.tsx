import { PanelLeftClose, Plus, Search, X } from 'lucide-react';
import type { RefObject } from 'react';
import { cn } from '@/shared/lib/utils';
import { Button } from '@/components/ui/button';
import { shellIconButtonClass, shellIconFocusClass, shellMotionClass } from '@/app/shellStyles';

export interface SidebarTopActionsProps {
  /** False in the narrow overlay, where there is no column to collapse. */
  collapsible: boolean;
  onCollapse?: () => void;
  /** Only used by the narrow overlay. */
  onCloseDrawer?: () => void;
  onCreate: () => void;
  createDisabled: boolean;
  searchOpen: boolean;
  onToggleSearch: () => void;
  /** The collapsed rail moves focus back here when the column expands. */
  collapseButtonRef?: RefObject<HTMLButtonElement | null>;
}

/**
 * The Web sidebar's top navigation row (#2851).
 *
 * The shell toggle or drawer close anchors the leading edge. Search and
 * New Session sit at the trailing edge of the sidebar's own toolbar.
 */
export function SidebarTopActions({
  collapsible,
  onCollapse,
  onCloseDrawer,
  onCreate,
  createDisabled, searchOpen, onToggleSearch,
  collapseButtonRef,
}: SidebarTopActionsProps) {
  return (
    <div
      data-testid="sidebar-top-actions"
      className="flex min-h-[calc(var(--nession-shell-icon-button-size)+2*var(--nession-shell-space-2))] shrink-0 items-center gap-[var(--nession-shell-space-1)] px-[var(--nession-shell-space-2)] py-[var(--nession-shell-space-2)]"
    >
      {(collapsible || onCloseDrawer) && (
        <button
          type="button"
          ref={collapseButtonRef}
          data-testid={collapsible ? 'sidebar-collapse' : 'sidebar-drawer-close'}
          aria-label={collapsible ? 'Collapse sidebar' : 'Close sessions'}
          title={collapsible ? 'Collapse sidebar' : 'Close sessions'}
          onClick={collapsible ? onCollapse : onCloseDrawer}
          className={cn(shellIconButtonClass, shellIconFocusClass, 'rounded-[var(--nession-radius-control)] text-muted-foreground hover:bg-accent max-lg:size-[length:var(--nession-projects-actions-touch-size)]')}
        >
          {collapsible ? <PanelLeftClose className="size-[length:var(--nession-icon-md)]" aria-hidden /> : <X className="size-[length:var(--nession-icon-md)]" aria-hidden />}
        </button>
      )}
      <Button
        type="button" size="icon-lg" variant="ghost" data-testid="sidebar-search-toggle"
        aria-label={searchOpen ? 'Close search' : 'Search sessions'}
        title={searchOpen ? 'Close search' : 'Search sessions'}
        aria-expanded={searchOpen} aria-controls="sidebar-search-field"
        onClick={onToggleSearch}
        className={cn('ml-auto text-muted-foreground max-lg:size-[length:var(--nession-projects-actions-touch-size)]', shellMotionClass)}
      >
        <Search aria-hidden />
      </Button>
      <Button
        type="button" size="icon-lg" variant="secondary" data-testid="create-session"
        aria-label="New Session" title="New Session" disabled={createDisabled}
        onClick={() => onCreate()}
        className="rounded-[var(--nession-radius-control)] max-lg:size-[length:var(--nession-projects-actions-touch-size)]"
      >
        <Plus aria-hidden />
      </Button>
    </div>
  );
}
