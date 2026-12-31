import { useMemo, useState } from 'react';
import {
  AlertTriangle,
  Check,
  ChevronDown,
  ChevronRight,
  Copy,
  Loader2,
  Plus,
  RefreshCw,
  Trash2,
} from 'lucide-react';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import {
  Dialog,
  DialogBody,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog';
import { OperationError } from '@/components/ui/operation-surface';
import { DetailEmpty } from '@/components/ui/resource-detail';
import { shortDigest } from '@/capabilities/images';
import type { SessionImageUse } from '@/generated/protocol/core/server-session-image-mounts/v1';
import { chromeMonoRole, chromeSansRole } from '@/shared/typography/chromeRoles';
import { cn } from '@/shared/lib/utils';
import type { SessionImageMountsState } from '../hooks/useSessionImageMounts';

interface SandboxMountsPanelProps {
  sessionId: string | null;
  state: SessionImageMountsState;
  onOpenAddMount: () => void;
}

interface ImageUseGroup {
  key: string;
  imageDigest: string | null;
  mountDigest: string;
  uses: SessionImageUse[];
}

function sourceLabel(source: SessionImageUse['source']): string {
  switch (source) {
    case 'manual':
      return 'Manual';
    case 'sandbox':
      return 'Sandbox';
    case 'capability':
      return 'Capability';
  }
}

function roleLabel(role: SessionImageUse['role']): string {
  switch (role) {
    case 'directory':
      return 'Directory';
    case 'rootfs':
      return 'RootFS';
    case 'overlay_lower':
      return 'Overlay lower';
    case 'toolchain':
      return 'Toolchain';
  }
}

function scopeLabel(scope: SessionImageUse['access_scope']): string {
  return scope === 'native_host' ? 'Native host' : 'Sandbox';
}

function MountUseRow({
  useItem,
  copied,
  busy,
  onCopy,
  onRelease,
}: {
  useItem: SessionImageUse;
  copied: boolean;
  busy: boolean;
  onCopy: (mountId: string, path: string) => void;
  onRelease: (item: SessionImageUse) => void;
}) {
  const displayPath = useItem.access_path ?? useItem.physical_path;
  return (
    <div
      data-testid="sandbox-mount-row"
      className="flex flex-col gap-[var(--nession-shell-space-2)] px-[var(--nession-shell-space-3)] py-[var(--nession-shell-space-2)]"
    >
      <div className="flex flex-wrap items-center justify-between gap-[var(--nession-rhythm-inline)]">
        <div className="flex flex-wrap items-center gap-[var(--nession-shell-space-1)]">
          <Badge variant="outline">{sourceLabel(useItem.source)}</Badge>
          <Badge variant="secondary">{roleLabel(useItem.role)}</Badge>
          <Badge variant="outline">{scopeLabel(useItem.access_scope)}</Badge>
          <Badge variant={useItem.accessibility === 'verified' ? 'default' : 'secondary'}>
            {useItem.state} · {useItem.accessibility}
          </Badge>
          <Badge variant="outline">Read-only</Badge>
          {useItem.consumer_count > 1 && (
            <span className={cn('text-muted-foreground', chromeSansRole('caption'))}>
              Shared ({useItem.consumer_count} active leases)
            </span>
          )}
        </div>
        <div className="flex items-center gap-[var(--nession-shell-space-1)]">
          {displayPath && (
            <Button
              type="button"
              size="sm"
              variant="outline"
              data-testid="sandbox-mount-copy"
              onClick={() => onCopy(useItem.mount_id, displayPath)}
            >
              {copied ? <Check aria-hidden="true" /> : <Copy aria-hidden="true" />}
              {copied ? 'Copied' : 'Copy path'}
            </Button>
          )}
          {useItem.can_release && (
            <Button
              type="button"
              size="sm"
              variant="outline"
              data-testid="sandbox-mount-release"
              disabled={busy}
              onClick={() => onRelease(useItem)}
            >
              <Trash2 aria-hidden="true" />
              Release
            </Button>
          )}
        </div>
      </div>
      <div className={cn('break-all text-muted-foreground', chromeMonoRole('code'))}>
        {useItem.access_path ? (
          <>
            Path: <span className="text-foreground">{useItem.access_path}</span>
          </>
        ) : (
          <>
            Physical: <span className="text-foreground">{useItem.physical_path}</span>
          </>
        )}
      </div>
      {useItem.reason && (
        <div className={cn('text-muted-foreground', chromeSansRole('caption'))}>
          {useItem.reason}
        </div>
      )}
    </div>
  );
}

function MountGroupCard({
  group,
  expanded,
  copiedId,
  busyMountId,
  onToggle,
  onCopy,
  onRelease,
}: {
  group: ImageUseGroup;
  expanded: boolean;
  copiedId: string | null;
  busyMountId: string | null;
  onToggle: () => void;
  onCopy: (id: string, path: string) => void;
  onRelease: (item: SessionImageUse) => void;
}) {
  return (
    <div
      data-testid="sandbox-mount-group"
      className="rounded-[var(--nession-radius-control)] border border-border bg-card"
    >
      <button
        type="button"
        className="flex w-full items-center justify-between gap-[var(--nession-rhythm-inline)] px-[var(--nession-shell-space-3)] py-[var(--nession-shell-space-2)] text-left hover:bg-muted/40"
        onClick={() => onToggle()}
      >
        <div className="flex min-w-0 items-center gap-[var(--nession-rhythm-inline)]">
          {expanded ? <ChevronDown aria-hidden="true" /> : <ChevronRight aria-hidden="true" />}
          <span className={cn('truncate text-foreground', chromeMonoRole('code'))}>
            {group.imageDigest ? shortDigest(group.imageDigest) : 'Unknown manifest'}
          </span>
          <span className={cn('truncate text-muted-foreground', chromeMonoRole('code'))}>
            physical {shortDigest(group.mountDigest)}
          </span>
        </div>
        <Badge variant="secondary">
          {group.uses.length} {group.uses.length === 1 ? 'use' : 'uses'}
        </Badge>
      </button>
      {expanded && (
        <div className="divide-y divide-border border-t border-border">
          {group.uses.map((useItem) => (
            <MountUseRow
              key={useItem.mount_id}
              useItem={useItem}
              copied={copiedId === useItem.mount_id}
              busy={busyMountId === useItem.mount_id}
              onCopy={onCopy}
              onRelease={onRelease}
            />
          ))}
        </div>
      )}
    </div>
  );
}

function ReleaseConfirmDialog({
  item,
  busy,
  error,
  onClose,
  onConfirm,
}: {
  item: SessionImageUse | null;
  busy: boolean;
  error: string | null;
  onClose: () => void;
  onConfirm: () => void;
}) {
  return (
    <Dialog
      open={item !== null}
      onOpenChange={(open) => {
        if (!open) {
          onClose();
        }
      }}
    >
      <DialogContent size="compact" data-testid="sandbox-mount-release-dialog">
        <DialogHeader>
          <DialogTitle>Release manual mount?</DialogTitle>
        </DialogHeader>
        <DialogBody className="flex flex-col gap-[var(--nession-shell-space-3)]">
          <DialogDescription>
            {item && item.consumer_count > 1
              ? `This releases only this Session's manual lease. ${
                  item.consumer_count - 1
                } other active consumer(s) share the physical mount and will remain mounted.`
              : 'This releases this Session’s manual lease and unmounts the physical EROFS mount if no other consumers remain. Cached image bytes stay available.'}
          </DialogDescription>
          {error && <OperationError>{error}</OperationError>}
        </DialogBody>
        <DialogFooter>
          <Button type="button" variant="outline" onClick={() => onClose()}>
            Cancel
          </Button>
          <Button
            type="button"
            variant="destructive"
            data-testid="sandbox-mount-release-confirm"
            disabled={busy}
            onClick={() => onConfirm()}
          >
            {busy ? 'Releasing...' : 'Release mount'}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

function MountsHeader({
  loading,
  canAdd,
  onRefresh,
  onAdd,
}: {
  loading: boolean;
  canAdd: boolean;
  onRefresh: () => void;
  onAdd: () => void;
}) {
  return (
    <div className="flex flex-wrap items-center justify-between gap-[var(--nession-rhythm-inline)]">
      <div className="flex flex-col gap-[var(--nession-shell-space-1)]">
        <div className={cn('text-foreground', chromeSansRole('primary'))}>Session Image Mounts</div>
        <p className={cn('text-muted-foreground', chromeSansRole('secondary'))}>
          Observed read-only EROFS mounts for this Session incarnation across manual mounts, Sandbox
          executions, and capabilities.
        </p>
      </div>
      <div className="flex items-center gap-[var(--nession-rhythm-inline)]">
        <Button
          type="button"
          size="sm"
          variant="outline"
          data-testid="sandbox-mounts-refresh"
          disabled={loading}
          onClick={() => onRefresh()}
        >
          <RefreshCw className={loading ? 'animate-spin' : undefined} aria-hidden="true" />
          Refresh
        </Button>
        <Button
          type="button"
          size="sm"
          data-testid="sandbox-mounts-add"
          disabled={!canAdd}
          onClick={() => onAdd()}
        >
          <Plus aria-hidden="true" />
          Mount image
        </Button>
      </div>
    </div>
  );
}

function groupUsesByImage(uses: readonly SessionImageUse[]): ImageUseGroup[] {
  const map = new Map<string, ImageUseGroup>();
  for (const u of uses) {
    const key = u.image_digest ?? u.mount_digest;
    const existing = map.get(key);
    if (existing) {
      existing.uses.push(u);
    } else {
      map.set(key, {
        key,
        imageDigest: u.image_digest ?? null,
        mountDigest: u.mount_digest,
        uses: [u],
      });
    }
  }
  return Array.from(map.values());
}

/**
 * Session-scoped Image Mounts & Usage panel (#4887).
 */
export function SandboxMountsPanel({
  sessionId,
  state,
  onOpenAddMount,
}: SandboxMountsPanelProps) {
  const { loading, response, error, refresh, unmountImage, busyMountId } = state;
  const [expandedGroups, setExpandedGroups] = useState<Record<string, boolean>>({});
  const [copiedId, setCopiedId] = useState<string | null>(null);
  const [confirmRelease, setConfirmRelease] = useState<SessionImageUse | null>(null);
  const [releaseError, setReleaseError] = useState<string | null>(null);
  const groups = useMemo(() => groupUsesByImage(response?.uses ?? []), [response?.uses]);

  const handleCopy = async (mountId: string, path: string) => {
    try {
      await navigator.clipboard.writeText(path);
      setCopiedId(mountId);
      setTimeout(() => setCopiedId((prev) => (prev === mountId ? null : prev)), 1500);
    } catch {
      // Clipboard may be unavailable
    }
  };
  const handleConfirmRelease = async () => {
    if (!confirmRelease) { return; }
    setReleaseError(null);
    const res = await unmountImage(confirmRelease.mount_id);
    if (res.success && res.released) {
      setConfirmRelease(null);
    } else {
      setReleaseError(res.error ?? 'Failed to release manual mount');
    }
  };
  if (!sessionId) {
    return (
      <DetailEmpty data-testid="sandbox-mounts-no-session">
        Select a Session to inspect mounted images.
      </DetailEmpty>
    );
  }

  return (
    <div
      data-testid="sandbox-mounts-panel"
      className="flex flex-col gap-[var(--nession-shell-space-3)] p-[var(--nession-shell-space-3)]"
    >
      <MountsHeader
        loading={loading}
        canAdd={Boolean(response?.session_instance_id)}
        onRefresh={refresh}
        onAdd={onOpenAddMount}
      />

      {response?.completeness === 'partial' && (
        <div
          data-testid="sandbox-mounts-partial"
          className={cn(
            'flex items-center gap-[var(--nession-rhythm-inline)] rounded-[var(--nession-radius-control)] border border-border bg-muted/50 px-[var(--nession-shell-space-3)] py-[var(--nession-shell-space-2)] text-muted-foreground',
            chromeSansRole('caption'),
          )}
        >
          <AlertTriangle aria-hidden="true" />
          Partial observation: physical mount manager status is unavailable on this host.
        </div>
      )}

      {error && (
        <div
          data-testid="sandbox-mounts-error"
          className="flex items-center justify-between gap-[var(--nession-rhythm-inline)]"
        >
          <OperationError>{error}</OperationError>
          <Button type="button" size="sm" variant="outline" onClick={() => refresh()}>
            Retry
          </Button>
        </div>
      )}

      {loading && !response ? (
        <div
          className={cn(
            'flex items-center gap-[var(--nession-rhythm-inline)] text-muted-foreground',
            chromeSansRole('secondary'),
          )}
        >
          <Loader2 className="animate-spin" aria-hidden="true" />
          Observing Session image mounts...
        </div>
      ) : !error && groups.length === 0 ? (
        <DetailEmpty data-testid="sandbox-mounts-empty">
          No EROFS images are currently mounted for this Session. Use Mount image to temporarily
          expose a read-only image directory on this Agent.
        </DetailEmpty>
      ) : (
        <div className="flex flex-col gap-[var(--nession-shell-space-2)]">
          {groups.map((group) => (
            <MountGroupCard
              key={group.key}
              group={group}
              expanded={expandedGroups[group.key] ?? true}
              copiedId={copiedId}
              busyMountId={busyMountId}
              onToggle={() =>
                setExpandedGroups((prev) => ({
                  ...prev,
                  [group.key]: !(prev[group.key] ?? true),
                }))
              }
              onCopy={(id, path) => void handleCopy(id, path)}
              onRelease={(item) => {
                setReleaseError(null);
                setConfirmRelease(item);
              }}
            />
          ))}
        </div>
      )}

      <ReleaseConfirmDialog
        item={confirmRelease}
        busy={busyMountId !== null}
        error={releaseError}
        onClose={() => { setConfirmRelease(null); setReleaseError(null); }}
        onConfirm={() => void handleConfirmRelease()}
      />
    </div>
  );
}
