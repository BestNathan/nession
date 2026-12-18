import { useEffect, useState } from 'react';
import { ArrowLeft, ArrowRight, Camera, Code2, Plus, RotateCw } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { cn } from '@/shared/lib/utils';
import type { ChromeTabView } from '../contracts';
import { CHROME_BTN_ICON_MD, CHROME_GAP_1, CHROME_GAP_2, CHROME_ICON_SM, CHROME_PAD_BAR, CHROME_TEXT_CODE } from './chromeStyles';

export interface ChromeToolbarProps {
  tab: ChromeTabView | null;
  canControl: boolean;
  canOpenTab: boolean;
  inspectorOpen: boolean;
  busy: boolean;
  onBack: () => void;
  onForward: () => void;
  onReload: () => void;
  onNavigate: (url: string) => void;
  onOpenTab: () => void;
  onRefreshCapture: () => void;
  onToggleInspector: () => void;
}

export function ChromeToolbar({
  tab, canControl, canOpenTab, inspectorOpen, busy,
  onBack, onForward, onReload, onNavigate, onOpenTab, onRefreshCapture, onToggleInspector,
}: ChromeToolbarProps) {
  const [address, setAddress] = useState(tab?.url ?? '');

  useEffect(() => {
    setAddress(tab?.url ?? '');
  }, [tab?.handle.tab_id, tab?.url]);

  const handleSubmit = (e: React.FormEvent) => {
    e.preventDefault();
    if (!canControl || !address.trim()) {
      return;
    }
    onNavigate(address);
  };

  return (
    <div
      data-testid="chrome-toolbar"
      className={cn('flex shrink-0 items-center border-b border-border bg-background', CHROME_GAP_2, CHROME_PAD_BAR)}
    >
      <div className={cn('flex shrink-0 items-center', CHROME_GAP_1)}>
        <Button type="button" variant="ghost" size="icon" className={CHROME_BTN_ICON_MD} aria-label="Back" data-testid="chrome-nav-back" disabled={!canControl || busy} onClick={() => onBack()}>
          <ArrowLeft className={CHROME_ICON_SM} />
        </Button>
        <Button type="button" variant="ghost" size="icon" className={CHROME_BTN_ICON_MD} aria-label="Forward" data-testid="chrome-nav-forward" disabled={!canControl || busy} onClick={() => onForward()}>
          <ArrowRight className={CHROME_ICON_SM} />
        </Button>
        <Button type="button" variant="ghost" size="icon" className={CHROME_BTN_ICON_MD} aria-label="Reload page" data-testid="chrome-nav-reload" disabled={!canControl || busy} onClick={() => onReload()}>
          <RotateCw className={CHROME_ICON_SM} />
        </Button>
      </div>

      <form onSubmit={handleSubmit} className={cn('flex min-w-0 flex-1 items-center', CHROME_GAP_1)}>
        <Input
          data-testid="chrome-address-input"
          aria-label="Page URL"
          placeholder={canControl ? 'Enter URL and press Enter…' : 'Take control to navigate…'}
          value={address}
          readOnly={!canControl}
          onChange={(e) => setAddress(e.target.value)}
          className={cn('h-[var(--nession-control-md)] min-w-0 flex-1', CHROME_TEXT_CODE)}
        />
      </form>

      <div className={cn('flex shrink-0 items-center', CHROME_GAP_1)}>
        <Button type="button" variant="ghost" size="icon" className={CHROME_BTN_ICON_MD} aria-label="New tab" data-testid="chrome-new-tab-btn" disabled={!canOpenTab || busy} onClick={() => onOpenTab()}>
          <Plus className={CHROME_ICON_SM} />
        </Button>
        <Button type="button" variant="ghost" size="icon" className={CHROME_BTN_ICON_MD} aria-label="Refresh capture" data-testid="chrome-refresh-capture-btn" disabled={!tab || busy} onClick={() => onRefreshCapture()}>
          <Camera className={CHROME_ICON_SM} />
        </Button>
        <Button type="button" variant={inspectorOpen ? 'secondary' : 'ghost'} size="icon" className={CHROME_BTN_ICON_MD} aria-label="Toggle semantic inspector" aria-pressed={inspectorOpen} data-testid="chrome-toggle-inspector-btn" disabled={!tab} onClick={() => onToggleInspector()}>
          <Code2 className={CHROME_ICON_SM} />
        </Button>
      </div>
    </div>
  );
}
