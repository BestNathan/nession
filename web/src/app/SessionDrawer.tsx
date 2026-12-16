import { useState, type ReactNode } from 'react';
import { Dialog } from '@base-ui/react/dialog';
import { PopupPortalContainerContext, usePopupPortalContainer } from '@/components/ui/popup-portal';
import { cn } from '@/shared/lib/utils';

export interface SessionDrawerProps {
  open: boolean;
  onClose: () => void;
  sidebar: ReactNode;
  finalFocus?: Dialog.Popup.Props['finalFocus'];
  onDismissed?: () => void;
}

/** The compact Web navigation keeps its list mounted across dialog dismissal. */
export function SessionDrawer({ open, onClose, sidebar, finalFocus, onDismissed }: SessionDrawerProps) {
  const [host, setHost] = useState<HTMLDivElement | null>(null);
  const container = usePopupPortalContainer();
  return (
    <Dialog.Root
      open={open}
      onOpenChange={(next) => { if (!next) { onClose(); } }}
      onOpenChangeComplete={(next) => { if (!next) { onDismissed?.(); } }}
    >
      <Dialog.Portal keepMounted container={container ?? undefined}>
        <Dialog.Backdrop
          data-testid="session-drawer-scrim"
          className="fixed inset-0 z-[var(--nession-overlay-dialog-z)] bg-overlay/40"
        />
        <Dialog.Popup
          data-testid="session-drawer-panel"
          aria-label="Sessions"
          finalFocus={finalFocus}
          className={cn(
            'fixed inset-y-0 left-0 z-[var(--nession-overlay-dialog-z)] flex w-[length:var(--nession-shell-session-drawer-width)] max-w-[length:var(--nession-overlay-viewport-max-width)] flex-col border-r border-border/60 bg-background shadow-[var(--nession-elevation-floating)] outline-none',
            'data-open:animate-in data-open:slide-in-from-left duration-200 motion-reduce:animate-none',
          )}
        >
          <PopupPortalContainerContext.Provider value={host}>
            <div data-testid="session-drawer" className="min-h-0 flex-1">{sidebar}</div>
            <div ref={setHost} data-experience={container?.getAttribute('data-experience') ?? undefined} className="contents" />
          </PopupPortalContainerContext.Provider>
        </Dialog.Popup>
      </Dialog.Portal>
    </Dialog.Root>
  );
}
