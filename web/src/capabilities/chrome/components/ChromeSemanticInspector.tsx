import { RefreshCw, X } from 'lucide-react';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { Separator } from '@/components/ui/separator';
import { WorkspaceBoundedScrollport } from '@/components/ui/workspace-scrollport';
import { cn } from '@/shared/lib/utils';
import type { ChromeActionTarget, ChromeSnapshotView } from '../contracts';
import {
  CHROME_BTN_ICON_SM,
  CHROME_BTN_SM,
  CHROME_GAP_1,
  CHROME_GAP_2,
  CHROME_GAP_3,
  CHROME_ICON_SM,
  CHROME_PAD_COMPACT,
  CHROME_PAD_PANEL,
  CHROME_PAD_ROW,
  CHROME_RADIUS_CONTROL,
  CHROME_TEXT_CAPTION,
  CHROME_TEXT_CODE,
  CHROME_TEXT_METADATA,
  CHROME_TEXT_PRIMARY,
} from './chromeStyles';

export interface ChromeSemanticInspectorProps {
  snapshot: ChromeSnapshotView | null;
  canInteract: boolean;
  busy: boolean;
  onRefresh: () => void;
  onClose: () => void;
  onClickElement: (target: ChromeActionTarget) => void;
}

function InspectorBody({
  snapshot,
  canInteract,
  busy,
  onClickElement,
}: {
  snapshot: ChromeSnapshotView;
  canInteract: boolean;
  busy: boolean;
  onClickElement: (target: ChromeActionTarget) => void;
}) {
  return (
    <>
      <div className={cn('flex flex-col', CHROME_GAP_1)}>
        <div className={cn('flex items-center justify-between', CHROME_GAP_2)}>
          <span className={cn('text-muted-foreground', CHROME_TEXT_METADATA)}>Actionable elements</span>
          {snapshot.truncated ? <Badge variant="secondary">Truncated</Badge> : null}
        </div>
        {snapshot.elements.length === 0 ? (
          <p className={cn('text-muted-foreground', CHROME_TEXT_METADATA)}>No elements reported in snapshot.</p>
        ) : (
          <ul className={cn('flex flex-col', CHROME_GAP_1)}>
            {snapshot.elements.map((el) => (
              <li
                key={el.ref_id}
                data-testid={`chrome-ax-ref-${el.ref_id}`}
                className={cn('flex items-center justify-between border border-border bg-background', CHROME_GAP_2, CHROME_PAD_COMPACT, CHROME_RADIUS_CONTROL)}
              >
                <div className="min-w-0 flex-1">
                  <div className={cn('flex items-center', CHROME_GAP_1)}>
                    <Badge variant="outline" className={CHROME_TEXT_CODE}>{el.ref_id}</Badge>
                    <span className={cn('truncate text-foreground', CHROME_TEXT_METADATA)}>
                      {el.redacted ? '[redacted]' : el.name || el.role}
                    </span>
                  </div>
                  <p className={cn('truncate text-muted-foreground', CHROME_TEXT_CAPTION)}>
                    {el.role}{el.tag ? ` <${el.tag}>` : ''}{el.disabled ? ' · disabled' : ''}
                  </p>
                </div>
                {el.interactive ? (
                  <Button
                    type="button"
                    variant="outline"
                    size="sm"
                    className={CHROME_BTN_SM}
                    disabled={!canInteract || el.disabled || busy}
                    onClick={() =>
                      onClickElement({
                        snapshot_id: snapshot.snapshot_id,
                        element_ref: el.ref_id,
                        frame_id: el.frame_id ?? null,
                      })
                    }
                  >
                    Click
                  </Button>
                ) : null}
              </li>
            ))}
          </ul>
        )}
      </div>
      <Separator />
      <div className={cn('flex flex-col', CHROME_GAP_1)}>
        <span className={cn('text-muted-foreground', CHROME_TEXT_METADATA)}>Readable text (untrusted page data)</span>
        <pre
          data-testid="chrome-inspector-readable-text"
          className={cn('overflow-auto whitespace-pre-wrap break-words border border-border bg-muted/40 text-foreground', CHROME_PAD_COMPACT, CHROME_RADIUS_CONTROL, CHROME_TEXT_CODE)}
        >
          {snapshot.readable_text || '(empty)'}
        </pre>
      </div>
    </>
  );
}

export function ChromeSemanticInspector({
  snapshot,
  canInteract,
  busy,
  onRefresh,
  onClose,
  onClickElement,
}: ChromeSemanticInspectorProps) {
  return (
    <aside
      data-testid="chrome-semantic-inspector"
      aria-label="Semantic Inspector"
      className="flex min-h-0 w-full flex-col border-border bg-card lg:w-[var(--nession-workspace-tree-width)] lg:shrink-0 lg:border-l"
    >
      <div className={cn('flex shrink-0 items-center justify-between border-b border-border', CHROME_GAP_2, CHROME_PAD_ROW)}>
        <div className="min-w-0">
          <p className={cn('truncate text-foreground', CHROME_TEXT_PRIMARY)}>Semantic Inspector</p>
          <p className={cn('truncate text-muted-foreground', CHROME_TEXT_METADATA)}>
            {snapshot ? `Epoch ${snapshot.document_epoch} · ${snapshot.elements.length} refs` : 'No snapshot loaded'}
          </p>
        </div>
        <div className={cn('flex items-center', CHROME_GAP_1)}>
          <Button type="button" variant="ghost" size="icon" className={CHROME_BTN_ICON_SM} aria-label="Refresh semantic snapshot" data-testid="chrome-inspector-refresh" disabled={busy} onClick={() => onRefresh()}>
            <RefreshCw className={CHROME_ICON_SM} />
          </Button>
          <Button type="button" variant="ghost" size="icon" className={CHROME_BTN_ICON_SM} aria-label="Close semantic inspector" data-testid="chrome-inspector-close" onClick={() => onClose()}>
            <X className={CHROME_ICON_SM} />
          </Button>
        </div>
      </div>

      <WorkspaceBoundedScrollport className={cn('flex flex-col', CHROME_GAP_3, CHROME_PAD_PANEL)}>
        {!snapshot ? (
          <p className={cn('text-muted-foreground', CHROME_TEXT_METADATA)}>
            Select a tab and click Refresh to inspect its accessibility tree and readable text.
          </p>
        ) : (
          <InspectorBody snapshot={snapshot} canInteract={canInteract} busy={busy} onClickElement={onClickElement} />
        )}
      </WorkspaceBoundedScrollport>
    </aside>
  );
}
