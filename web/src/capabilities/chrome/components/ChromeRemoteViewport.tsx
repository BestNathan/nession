import { useRef, useState } from 'react';
import {
  AlertTriangle,
  CornerDownLeft,
  Eye,
  Hand,
  Lock,
  RefreshCw,
  ShieldOff,
  ZoomIn,
  ZoomOut,
} from 'lucide-react';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { cn } from '@/shared/lib/utils';
import { workspaceFixedContextClearanceClass } from '@/shared/lib/workspaceScrollClearance';
import type {
  ChromeCoordinateTarget,
  ChromeLeaseView,
  ChromeTabView,
  ChromeViewFrame,
} from '../contracts';
import type { ChromeStreamStatus } from '../hooks/useChromeWorkspace';
import {
  formatLeaseHolder,
  formatViewportLabel,
  mapPointerToRemoteViewport,
  type ChromeFailureDescriptor,
  type ChromeInputGuardResult,
} from '../model';
import {
  CHROME_BTN_ICON_SM,
  CHROME_BTN_SM,
  CHROME_GAP_1,
  CHROME_GAP_2,
  CHROME_ICON_MD,
  CHROME_ICON_SM,
  CHROME_PAD_BAR,
  CHROME_PAD_COMPACT,
  CHROME_PAD_ROW,
  CHROME_RADIUS_CONTROL,
  CHROME_TEXT_METADATA,
  CHROME_TEXT_PRIMARY,
} from './chromeStyles';

export interface ChromeRemoteViewportProps {
  tab: ChromeTabView | null;
  frame: ChromeViewFrame | null;
  streamStatus: ChromeStreamStatus;
  effectiveLease: ChromeLeaseView | null;
  hasHumanControl: boolean;
  leaseConflict: ChromeLeaseView | null;
  holderId: string;
  inputGuard: ChromeInputGuardResult;
  failure: ChromeFailureDescriptor | null;
  busy: boolean;
  onTakeControl: (takeover?: boolean) => void;
  onReleaseControl: () => void;
  onRefreshCapture: () => void;
  onClickCoordinate: (coordinate: ChromeCoordinateTarget) => void;
  onTypeText: (text: string, submit: boolean) => void;
  onPressKey: (key: string, modifiers?: string[]) => void;
  onScrollViewport: (deltaX: number, deltaY: number, x?: number | null, y?: number | null) => void;
}

const MIN_LOCAL_ZOOM = 0.5;
const MAX_LOCAL_ZOOM = 2.5;
const ZOOM_STEP = 0.25;
const SPECIAL_KEYS = new Set([
  'Enter', 'Escape', 'Tab', 'Backspace',
  'ArrowUp', 'ArrowDown', 'ArrowLeft', 'ArrowRight', 'PageUp', 'PageDown',
]);

function resolveStreamBadge(streamStatus: ChromeStreamStatus, hasFrame: boolean) {
  if (streamStatus.revoked) {
    return { label: 'Revoked', variant: 'destructive' as const };
  }
  if (streamStatus.stale) {
    return { label: 'Stale', variant: 'secondary' as const };
  }
  if (streamStatus.active && streamStatus.mode === 'screencast') {
    return { label: 'Live', variant: 'default' as const };
  }
  if (hasFrame) {
    return { label: 'Snapshot', variant: 'secondary' as const };
  }
  return { label: 'Idle', variant: 'outline' as const };
}

function ViewportStatusStrip({
  tab,
  frame,
  streamStatus,
  effectiveLease,
  hasHumanControl,
  holderId,
  localZoom,
  setLocalZoom,
  busy,
  onTakeControl,
  onReleaseControl,
}: {
  tab: ChromeTabView | null;
  frame: ChromeViewFrame | null;
  streamStatus: ChromeStreamStatus;
  effectiveLease: ChromeLeaseView | null;
  hasHumanControl: boolean;
  holderId: string;
  localZoom: number;
  setLocalZoom: React.Dispatch<React.SetStateAction<number>>;
  busy: boolean;
  onTakeControl: (takeover?: boolean) => void;
  onReleaseControl: () => void;
}) {
  const streamBadge = resolveStreamBadge(streamStatus, frame !== null);
  return (
    <div
      className={cn(
        'flex shrink-0 flex-wrap items-center justify-between border-b border-border bg-background/90',
        CHROME_GAP_2,
        CHROME_PAD_BAR,
        CHROME_TEXT_METADATA,
      )}
    >
      <div className={cn('flex min-w-0 flex-wrap items-center', CHROME_GAP_2)}>
        <Badge variant={streamBadge.variant} data-testid="chrome-stream-status-badge">
          {streamBadge.label}
        </Badge>
        {tab ? (
          <Badge variant={tab.access === 'interactive' ? 'outline' : 'secondary'} data-testid="chrome-tab-access-badge">
            {tab.access === 'interactive' ? 'Interactive' : 'Read only'}
          </Badge>
        ) : null}
        <span data-testid="chrome-lease-summary" className={cn('flex items-center truncate text-muted-foreground', CHROME_GAP_1)}>
          {hasHumanControl ? <Hand className={cn(CHROME_ICON_SM, 'text-foreground')} /> : <Eye className={CHROME_ICON_SM} />}
          {formatLeaseHolder(effectiveLease, holderId)}
        </span>
        {frame ? (
          <span className="hidden text-muted-foreground sm:inline">
            {formatViewportLabel(frame.viewport)} · #{frame.frame_seq}
          </span>
        ) : null}
      </div>

      <div className={cn('flex items-center', CHROME_GAP_1)}>
        <div className={cn('flex items-center border border-border bg-background', CHROME_RADIUS_CONTROL)}>
          <Button
            type="button"
            variant="ghost"
            size="icon"
            className={CHROME_BTN_ICON_SM}
            aria-label="Zoom out local view"
            disabled={localZoom <= MIN_LOCAL_ZOOM}
            onClick={() => setLocalZoom((z) => Math.max(MIN_LOCAL_ZOOM, Math.round((z - ZOOM_STEP) * 100) / 100))}
          >
            <ZoomOut className={CHROME_ICON_SM} />
          </Button>
          <button
            type="button"
            className={cn('tabular-nums text-muted-foreground hover:text-foreground', CHROME_PAD_COMPACT, CHROME_TEXT_METADATA)}
            aria-label="Reset local zoom"
            onClick={() => setLocalZoom(1)}
          >
            {Math.round(localZoom * 100)}%
          </button>
          <Button
            type="button"
            variant="ghost"
            size="icon"
            className={CHROME_BTN_ICON_SM}
            aria-label="Zoom in local view"
            disabled={localZoom >= MAX_LOCAL_ZOOM}
            onClick={() => setLocalZoom((z) => Math.min(MAX_LOCAL_ZOOM, Math.round((z + ZOOM_STEP) * 100) / 100))}
          >
            <ZoomIn className={CHROME_ICON_SM} />
          </Button>
        </div>

        {hasHumanControl ? (
          <Button
            type="button"
            variant="outline"
            size="sm"
            className={CHROME_BTN_SM}
            data-testid="chrome-release-control-btn"
            disabled={busy}
            onClick={() => onReleaseControl()}
          >
            Release control
          </Button>
        ) : (
          <Button
            type="button"
            variant="default"
            size="sm"
            className={CHROME_BTN_SM}
            data-testid="chrome-take-control-btn"
            disabled={busy || !tab || tab.access !== 'interactive' || streamStatus.revoked}
            onClick={() => onTakeControl(false)}
          >
            Take control
          </Button>
        )}
      </div>
    </div>
  );
}

function ViewportBanner({
  leaseConflict,
  failure,
  holderId,
  busy,
  onTakeControl,
  onRefreshCapture,
}: {
  leaseConflict: ChromeLeaseView | null;
  failure: ChromeFailureDescriptor | null;
  holderId: string;
  busy: boolean;
  onTakeControl: (takeover: boolean) => void;
  onRefreshCapture: () => void;
}) {
  if (leaseConflict) {
    return (
      <div
        role="alert"
        data-testid="chrome-lease-conflict-banner"
        className={cn('flex shrink-0 flex-wrap items-center justify-between border-b border-border bg-muted/60', CHROME_GAP_2, CHROME_PAD_ROW, CHROME_TEXT_METADATA)}
      >
        <span className={cn('flex items-center text-foreground', CHROME_GAP_1)}>
          <AlertTriangle className={CHROME_ICON_SM} />
          {formatLeaseHolder(leaseConflict, holderId)}. Preempting requires explicit takeover.
        </span>
        <Button type="button" variant="default" size="sm" className={CHROME_BTN_SM} data-testid="chrome-confirm-takeover-btn" disabled={busy} onClick={() => onTakeControl(true)}>
          Take over control
        </Button>
      </div>
    );
  }
  if (!failure || failure.category === 'none') {
    return null;
  }
  return (
    <div
      role="alert"
      data-testid="chrome-failure-banner"
      data-failure-category={failure.category}
      className={cn('flex shrink-0 flex-wrap items-center justify-between border-b border-border bg-destructive/10 text-destructive', CHROME_GAP_2, CHROME_PAD_ROW, CHROME_TEXT_METADATA)}
    >
      <span className={cn('flex items-center', CHROME_GAP_1)}>
        {failure.category === 'unauthorized' ? <ShieldOff className={CHROME_ICON_SM} /> : <AlertTriangle className={CHROME_ICON_SM} />}
        <span><strong>{failure.title}:</strong> {failure.detail}</span>
      </span>
      <Button type="button" variant="outline" size="sm" className={CHROME_BTN_SM} onClick={() => onRefreshCapture()}>
        <RefreshCw className={CHROME_ICON_SM} />
        Retry
      </Button>
    </div>
  );
}

function ViewportInputBar({
  inputGuard,
  busy,
  onTypeText,
  onPressKey,
}: {
  inputGuard: ChromeInputGuardResult;
  busy: boolean;
  onTypeText: (text: string, submit: boolean) => void;
  onPressKey: (key: string, modifiers?: string[]) => void;
}) {
  const [textInput, setTextInput] = useState('');
  const [isComposing, setIsComposing] = useState(false);

  const sendText = (submit: boolean) => {
    if (!inputGuard.allowed || isComposing || !textInput) {
      return;
    }
    onTypeText(textInput, submit);
    setTextInput('');
  };

  return (
    <div
      data-testid="chrome-input-bar"
      data-workspace-fixed-role="context"
      className={cn(
        'flex shrink-0 items-center border-t border-border bg-background',
        CHROME_GAP_2,
        CHROME_PAD_ROW,
        workspaceFixedContextClearanceClass,
      )}
    >
      {!inputGuard.allowed ? (
        <div className={cn('flex min-w-0 flex-1 items-center text-muted-foreground', CHROME_GAP_1, CHROME_TEXT_METADATA)}>
          <Lock className={CHROME_ICON_SM} />
          <span className="truncate" data-testid="chrome-input-guard-message">
            {inputGuard.message ?? 'Input disabled.'}
          </span>
        </div>
      ) : (
        <>
          <Input
            data-testid="chrome-remote-text-input"
            aria-label="Send text to remote Chrome page"
            placeholder="Type text to send to focused element (IME supported)…"
            value={textInput}
            onChange={(e) => setTextInput(e.target.value)}
            onCompositionStart={() => setIsComposing(true)}
            onCompositionEnd={() => setIsComposing(false)}
            onKeyDown={(e) => {
              if (e.key === 'Enter' && !isComposing) {
                e.preventDefault();
                sendText(true);
              }
            }}
            className={cn('h-[var(--nession-control-md)] min-w-0 flex-1', CHROME_TEXT_METADATA)}
          />
          <Button type="button" variant="outline" size="sm" className={cn(CHROME_BTN_SM, 'shrink-0')} data-testid="chrome-send-text-btn" disabled={!textInput || isComposing || busy} onClick={() => sendText(false)}>
            Type
          </Button>
          <Button type="button" variant="default" size="sm" className={cn(CHROME_BTN_SM, 'shrink-0')} data-testid="chrome-send-enter-btn" disabled={isComposing || busy} onClick={() => (textInput ? sendText(true) : onPressKey('Enter'))}>
            <CornerDownLeft className={CHROME_ICON_SM} />
            Enter
          </Button>
        </>
      )}
    </div>
  );
}

export function ChromeRemoteViewport(props: ChromeRemoteViewportProps) {
  const {
    tab, frame, streamStatus, inputGuard,
    onRefreshCapture, onClickCoordinate, onTypeText, onPressKey, onScrollViewport,
  } = props;
  const imageRef = useRef<HTMLImageElement>(null);
  const [localZoom, setLocalZoom] = useState(1);

  const handleImageClick = (e: React.MouseEvent<HTMLImageElement>) => {
    if (!inputGuard.allowed || !frame || !imageRef.current) {
      return;
    }
    const rect = imageRef.current.getBoundingClientRect();
    const coord = mapPointerToRemoteViewport(
      e.clientX - rect.left,
      e.clientY - rect.top,
      { boxWidth: rect.width, boxHeight: rect.height, imageWidth: frame.width_px, imageHeight: frame.height_px },
      frame,
    );
    if (coord) {
      onClickCoordinate(coord);
    }
  };

  const handleKeyDown = (e: React.KeyboardEvent<HTMLDivElement>) => {
    if (!inputGuard.allowed || e.target !== e.currentTarget || !SPECIAL_KEYS.has(e.key)) {
      return;
    }
    e.preventDefault();
    const modifiers: string[] = [];
    if (e.ctrlKey) { modifiers.push('Control'); }
    if (e.metaKey) { modifiers.push('Meta'); }
    if (e.altKey) { modifiers.push('Alt'); }
    if (e.shiftKey) { modifiers.push('Shift'); }
    onPressKey(e.key, modifiers);
  };

  return (
    <div data-testid="chrome-remote-viewport" className="flex min-h-0 flex-1 flex-col overflow-hidden bg-muted/20">
      <ViewportStatusStrip
        tab={tab}
        frame={frame}
        streamStatus={streamStatus}
        effectiveLease={props.effectiveLease}
        hasHumanControl={props.hasHumanControl}
        holderId={props.holderId}
        localZoom={localZoom}
        setLocalZoom={setLocalZoom}
        busy={props.busy}
        onTakeControl={props.onTakeControl}
        onReleaseControl={props.onReleaseControl}
      />
      <ViewportBanner
        leaseConflict={props.leaseConflict}
        failure={props.failure}
        holderId={props.holderId}
        busy={props.busy}
        onTakeControl={props.onTakeControl}
        onRefreshCapture={onRefreshCapture}
      />
      <div
        tabIndex={0}
        data-testid="chrome-viewport-stage"
        data-input-allowed={inputGuard.allowed ? 'true' : 'false'}
        onWheel={(e) => {
          if (inputGuard.allowed && frame && (Math.abs(e.deltaX) >= 1 || Math.abs(e.deltaY) >= 1)) {
            onScrollViewport(Math.round(e.deltaX), Math.round(e.deltaY));
          }
        }}
        onKeyDown={handleKeyDown}
        className={cn('relative flex min-h-0 flex-1 items-center justify-center overflow-auto focus:outline-none', CHROME_PAD_COMPACT)}
      >
        {streamStatus.revoked ? (
          <div data-testid="chrome-revoked-state" className={cn('flex flex-col items-center text-center text-muted-foreground', CHROME_GAP_2)}>
            <ShieldOff className={cn(CHROME_ICON_MD, 'text-destructive')} />
            <p className={cn('text-foreground', CHROME_TEXT_PRIMARY)}>Tab authorization revoked</p>
            <p className={CHROME_TEXT_METADATA}>The last frame was cleared because access to this tab was revoked in Chrome.</p>
          </div>
        ) : !tab ? (
          <div data-testid="chrome-no-tab-state" className={cn('flex flex-col items-center text-center text-muted-foreground', CHROME_GAP_1)}>
            <p className={cn('text-foreground', CHROME_TEXT_PRIMARY)}>No tab selected</p>
            <p className={CHROME_TEXT_METADATA}>Select an authorized tab or open a new tab to view the remote page.</p>
          </div>
        ) : !frame ? (
          <div data-testid="chrome-awaiting-frame-state" className={cn('flex flex-col items-center text-center text-muted-foreground', CHROME_GAP_2)}>
            <p className={cn('text-foreground', CHROME_TEXT_PRIMARY)}>Waiting for remote capture…</p>
            <p className={CHROME_TEXT_METADATA}>Streaming {tab.title || tab.url} (epoch {tab.document_epoch}).</p>
            <Button type="button" variant="outline" size="sm" onClick={() => onRefreshCapture()}>
              <RefreshCw className={CHROME_ICON_SM} />
              Capture screenshot
            </Button>
          </div>
        ) : (
          <div
            className="relative flex max-h-full max-w-full items-center justify-center"
            style={{ transform: localZoom === 1 ? undefined : `scale(${localZoom})`, transformOrigin: 'center center' }}
          >
            <img
              ref={imageRef}
              src={`data:${frame.mime_type};base64,${frame.image_b64}`}
              alt={`Remote Chrome page: ${tab.title || tab.url}`}
              data-testid="chrome-remote-frame-img"
              data-frame-seq={frame.frame_seq}
              data-document-epoch={frame.document_epoch}
              draggable={false}
              onClick={handleImageClick}
              className={cn(
                'max-h-full max-w-full select-none border border-border object-contain',
                CHROME_RADIUS_CONTROL,
                inputGuard.allowed ? 'cursor-pointer' : 'cursor-default opacity-95',
              )}
            />
          </div>
        )}
      </div>
      <ViewportInputBar inputGuard={inputGuard} busy={props.busy} onTypeText={onTypeText} onPressKey={onPressKey} />
    </div>
  );
}
