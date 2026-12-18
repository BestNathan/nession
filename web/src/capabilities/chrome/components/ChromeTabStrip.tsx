import { useState } from 'react';
import { Bot, Lock, Plus, X } from 'lucide-react';
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from '@/components/ui/alert-dialog';
import { Button } from '@/components/ui/button';
import { cn } from '@/shared/lib/utils';
import type { ChromeTabView } from '../contracts';
import {
  CHROME_BTN_ICON_SM,
  CHROME_GAP_1,
  CHROME_ICON_SM,
  CHROME_PAD_BAR,
  CHROME_PAD_COMPACT,
  CHROME_RADIUS_CONTROL,
  CHROME_TEXT_METADATA,
} from './chromeStyles';

export interface ChromeTabStripProps {
  tabs: readonly ChromeTabView[];
  selectedTabId: string | null;
  isExternal: boolean;
  canCloseTab: boolean;
  busy: boolean;
  onSelectTab: (tab: ChromeTabView) => void;
  onCloseTab: (tab: ChromeTabView) => void;
  onOpenTab: () => void;
}

function TabStripItem({
  tab,
  active,
  canCloseTab,
  busy,
  onSelect,
  onRequestClose,
}: {
  tab: ChromeTabView;
  active: boolean;
  canCloseTab: boolean;
  busy: boolean;
  onSelect: () => void;
  onRequestClose: (e: React.MouseEvent) => void;
}) {
  return (
    <div
      data-testid={`chrome-tab-${tab.handle.tab_id}`}
      data-active={active ? 'true' : 'false'}
      className={cn(
        'flex shrink-0 items-center border transition-colors',
        CHROME_GAP_1,
        CHROME_PAD_COMPACT,
        CHROME_RADIUS_CONTROL,
        CHROME_TEXT_METADATA,
        active
          ? 'border-border bg-background text-foreground'
          : 'border-transparent text-muted-foreground hover:bg-background/60 hover:text-foreground',
      )}
    >
      <button type="button" className={cn('flex min-w-0 flex-1 items-center text-left', CHROME_GAP_1)} onClick={onSelect}>
        {tab.access === 'read_only' ? <Lock className={cn(CHROME_ICON_SM, 'text-muted-foreground')} aria-label="Read only" /> : null}
        {tab.lease?.holder_kind === 'agent' ? <Bot className={cn(CHROME_ICON_SM, 'text-foreground')} aria-label="AI active" /> : null}
        <span className="truncate">{tab.title || tab.url || tab.handle.tab_id}</span>
      </button>
      {canCloseTab && tab.access === 'interactive' ? (
        <button
          type="button"
          aria-label={`Close tab ${tab.title || tab.handle.tab_id}`}
          data-testid={`chrome-tab-close-${tab.handle.tab_id}`}
          disabled={busy}
          onClick={onRequestClose}
          className={cn('text-muted-foreground hover:bg-muted hover:text-foreground', CHROME_RADIUS_CONTROL)}
        >
          <X className={CHROME_ICON_SM} />
        </button>
      ) : null}
    </div>
  );
}

export function ChromeTabStrip({
  tabs,
  selectedTabId,
  isExternal,
  canCloseTab,
  busy,
  onSelectTab,
  onCloseTab,
  onOpenTab,
}: ChromeTabStripProps) {
  const [pendingCloseTab, setPendingCloseTab] = useState<ChromeTabView | null>(null);

  const requestClose = (tab: ChromeTabView, e: React.MouseEvent) => {
    e.stopPropagation();
    if (isExternal) {
      setPendingCloseTab(tab);
    } else {
      onCloseTab(tab);
    }
  };

  return (
    <>
      <div
        data-testid="chrome-tab-strip"
        className={cn('flex shrink-0 items-center overflow-x-auto border-b border-border bg-muted/30', CHROME_GAP_1, CHROME_PAD_BAR)}
      >
        {tabs.map((tab) => (
          <TabStripItem
            key={tab.handle.tab_id}
            tab={tab}
            active={tab.handle.tab_id === selectedTabId}
            canCloseTab={canCloseTab}
            busy={busy}
            onSelect={() => onSelectTab(tab)}
            onRequestClose={(e) => requestClose(tab, e)}
          />
        ))}
        <Button type="button" variant="ghost" size="icon" className={cn(CHROME_BTN_ICON_SM, 'shrink-0')} aria-label="Open new tab" disabled={busy} onClick={() => onOpenTab()}>
          <Plus className={CHROME_ICON_SM} />
        </Button>
      </div>

      <AlertDialog open={pendingCloseTab !== null} onOpenChange={(open) => { if (!open) { setPendingCloseTab(null); } }}>
        <AlertDialogContent data-testid="chrome-external-close-confirm">
          <AlertDialogHeader>
            <AlertDialogTitle>Close external Chrome tab?</AlertDialogTitle>
            <AlertDialogDescription>
              This tab belongs to a user-owned external Chrome browser ({pendingCloseTab?.title || pendingCloseTab?.url}). Closing it will close the real tab in that browser.
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>Cancel</AlertDialogCancel>
            <AlertDialogAction
              data-testid="chrome-external-close-confirm-btn"
              onClick={() => {
                if (pendingCloseTab) {
                  onCloseTab(pendingCloseTab);
                  setPendingCloseTab(null);
                }
              }}
            >
              Close tab
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </>
  );
}
