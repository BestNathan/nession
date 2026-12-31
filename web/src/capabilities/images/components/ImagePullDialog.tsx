import { Download, Loader2, RefreshCw } from 'lucide-react';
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
import { Input } from '@/components/ui/input';
import { OperationError } from '@/components/ui/operation-surface';
import { chromeMonoRole, chromeSansRole } from '@/shared/typography/chromeRoles';
import { cn } from '@/shared/lib/utils';
import { useImagePullDialog } from '../hooks/useImagePullDialog';
import type { ImagePullResolution } from '@/generated/protocol/core/server-image-pull-resolve/v1';
import type { ImagePullOperation } from '@/generated/protocol/core/server-image-pull-get/v1';

interface ImagePullDialogProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  defaultPlatform?: string;
  onPulled?: () => void;
  onPullAndMount?: (manifestDigest: string) => void;
}

function shortDigest(digest: string): string {
  const hex = digest.startsWith('sha256:') ? digest.slice(7) : digest;
  return `sha256:${hex.slice(0, 12)}`;
}

function formatBytes(bytes: number | bigint): string {
  const n = Number(bytes);
  if (n < 1024) {
    return `${n} B`;
  }
  if (n < 1024 * 1024) {
    return `${(n / 1024).toFixed(1)} KiB`;
  }
  return `${(n / (1024 * 1024)).toFixed(1)} MiB`;
}

function PullResolutionSummary({
  resolution,
  tagConflict,
  confirmOverwrite,
  onConfirmOverwrite,
}: {
  resolution: ImagePullResolution;
  tagConflict: boolean;
  confirmOverwrite: boolean;
  onConfirmOverwrite: (checked: boolean) => void;
}) {
  return (
    <div
      data-testid="image-pull-metadata"
      className="flex flex-col gap-[var(--nession-shell-space-2)] rounded-[var(--nession-radius-control)] border border-border bg-muted/40 p-[var(--nession-shell-space-3)]"
    >
      <div className="flex flex-wrap items-center gap-[var(--nession-shell-space-1)]">
        <Badge variant="secondary">{resolution.image_kind}</Badge>
        <Badge variant="outline">{resolution.platform}</Badge>
        <Badge variant="outline">{formatBytes(resolution.layer_size)}</Badge>
        {resolution.already_present && <Badge>Already in CAS</Badge>}
      </div>
      <div className={cn('break-all text-muted-foreground', chromeMonoRole('code'))}>
        Source: {resolution.source_registry}/{resolution.source_repository} (
        {shortDigest(resolution.source_digest)})
      </div>
      <div className={cn('break-all text-muted-foreground', chromeMonoRole('code'))}>
        Selected Manifest: {shortDigest(resolution.selected_manifest_digest)} · Layer:{' '}
        {shortDigest(resolution.layer_digest)}
      </div>
      {tagConflict && (
        <label
          className={cn(
            'flex items-start gap-[var(--nession-rhythm-inline)] text-destructive',
            chromeSansRole('caption'),
          )}
        >
          <input
            type="checkbox"
            data-testid="image-pull-confirm-overwrite"
            checked={confirmOverwrite}
            onChange={(e) => onConfirmOverwrite(e.target.checked)}
          />
          <span>
            Local tag already points to {shortDigest(resolution.existing_tag_digest ?? '')}. Confirm
            CAS tag update.
          </span>
        </label>
      )}
    </div>
  );
}

function PullProgressCard({
  operation,
  mountAfterPull,
}: {
  operation: ImagePullOperation;
  mountAfterPull: boolean;
}) {
  return (
    <div
      data-testid="image-pull-progress"
      className="flex flex-col gap-[var(--nession-shell-space-1)] rounded-[var(--nession-radius-control)] border border-border bg-card p-[var(--nession-shell-space-3)]"
    >
      <div className="flex items-center justify-between">
        <span className={cn('capitalize text-foreground', chromeSansRole('secondary'))}>
          Phase: {operation.phase}
        </span>
        {operation.total_bytes !== null && operation.total_bytes !== undefined && (
          <span className={cn('text-muted-foreground', chromeMonoRole('code'))}>
            {formatBytes(operation.bytes_downloaded)} / {formatBytes(operation.total_bytes)}
          </span>
        )}
      </div>
      {operation.phase === 'ready' && !mountAfterPull && (
        <div className={cn('text-muted-foreground', chromeSansRole('caption'))}>
          Imported into Library. No mount was created.
        </div>
      )}
    </div>
  );
}

function PullInputFields({
  reference,
  platform,
  localRepo,
  localTag,
  resolving,
  onReferenceChange,
  onPlatformChange,
  onLocalRepoChange,
  onLocalTagChange,
  onResolve,
}: {
  reference: string;
  platform: string;
  localRepo: string;
  localTag: string;
  resolving: boolean;
  onReferenceChange: (v: string) => void;
  onPlatformChange: (v: string) => void;
  onLocalRepoChange: (v: string) => void;
  onLocalTagChange: (v: string) => void;
  onResolve: () => void;
}) {
  return (
    <>
      <div className="flex flex-col gap-[var(--nession-shell-space-1)]">
        <label htmlFor="image-pull-reference" className={chromeSansRole('secondary')}>
          OCI Reference
        </label>
        <Input
          id="image-pull-reference"
          data-testid="image-pull-reference"
          placeholder="ghcr.io/bestnathan/nession-toolchain:gh-2.105.0"
          value={reference}
          onChange={(e) => onReferenceChange(e.target.value)}
        />
      </div>

      <div className="grid grid-cols-1 gap-[var(--nession-shell-space-2)] sm:grid-cols-3">
        <div className="flex flex-col gap-[var(--nession-shell-space-1)]">
          <label htmlFor="image-pull-platform" className={chromeSansRole('caption')}>
            Linux Platform
          </label>
          <select
            id="image-pull-platform"
            data-testid="image-pull-platform"
            value={platform}
            onChange={(e) => onPlatformChange(e.target.value)}
            className={cn(
              'w-full rounded-[var(--nession-radius-control)] border border-input bg-background px-[var(--nession-shell-space-2)] py-[var(--nession-shell-space-2)] text-foreground',
              chromeSansRole('caption'),
            )}
          >
            <option value="linux/amd64">linux/amd64</option>
            <option value="linux/arm64">linux/arm64</option>
          </select>
        </div>
        <div className="flex flex-col gap-[var(--nession-shell-space-1)]">
          <label htmlFor="image-pull-local-repo" className={chromeSansRole('caption')}>
            Local repository
          </label>
          <Input
            id="image-pull-local-repo"
            data-testid="image-pull-local-repo"
            placeholder="auto"
            value={localRepo}
            onChange={(e) => onLocalRepoChange(e.target.value)}
          />
        </div>
        <div className="flex flex-col gap-[var(--nession-shell-space-1)]">
          <label htmlFor="image-pull-local-tag" className={chromeSansRole('caption')}>
            Local tag
          </label>
          <Input
            id="image-pull-local-tag"
            data-testid="image-pull-local-tag"
            placeholder="auto"
            value={localTag}
            onChange={(e) => onLocalTagChange(e.target.value)}
          />
        </div>
      </div>

      <div className="flex justify-end">
        <Button
          type="button"
          size="sm"
          variant="outline"
          data-testid="image-pull-resolve"
          disabled={resolving || !reference.trim()}
          onClick={() => onResolve()}
        >
          {resolving ? (
            <>
              <Loader2 className="animate-spin" aria-hidden="true" />
              Inspecting...
            </>
          ) : (
            <>
              <RefreshCw aria-hidden="true" />
              Inspect metadata
            </>
          )}
        </Button>
      </div>
    </>
  );
}

/**
 * Library -> Pull image dialog (#4887).
 */
export function ImagePullDialog({
  open,
  onOpenChange,
  defaultPlatform = 'linux/amd64',
  onPulled,
  onPullAndMount,
}: ImagePullDialogProps) {
  const pull = useImagePullDialog({
    open,
    defaultPlatform,
    onOpenChange,
    onPulled,
    onPullAndMount,
  });

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent size="standard" data-testid="image-pull-dialog">
        <DialogHeader>
          <DialogTitle className="flex items-center gap-[var(--nession-rhythm-inline)]">
            <Download aria-hidden="true" />
            Pull OCI EROFS Image
          </DialogTitle>
          <DialogDescription>
            Import an already-built Nession OCI/EROFS image from an approved registry into the
            Server Library. Pull alone never mounts the image.
          </DialogDescription>
        </DialogHeader>

        <DialogBody className="flex flex-col gap-[var(--nession-shell-space-3)]">
          <PullInputFields
            reference={pull.reference}
            platform={pull.platform}
            localRepo={pull.localRepo}
            localTag={pull.localTag}
            resolving={pull.resolving}
            onReferenceChange={pull.setReference}
            onPlatformChange={pull.setPlatform}
            onLocalRepoChange={pull.setLocalRepo}
            onLocalTagChange={pull.setLocalTag}
            onResolve={() => void pull.handleResolve()}
          />
          {pull.resolution && (
            <PullResolutionSummary
              resolution={pull.resolution}
              tagConflict={pull.tagConflict}
              confirmOverwrite={pull.confirmOverwrite}
              onConfirmOverwrite={pull.setConfirmOverwrite}
            />
          )}
          {pull.operation && (
            <PullProgressCard operation={pull.operation} mountAfterPull={pull.mountAfterPull} />
          )}
          {pull.error && <OperationError testId="image-pull-error">{pull.error}</OperationError>}
        </DialogBody>

        <DialogFooter>
          <Button type="button" variant="outline" onClick={() => onOpenChange(false)}>
            Close
          </Button>
          <Button
            type="button"
            variant="secondary"
            data-testid="image-pull-submit-only"
            disabled={!pull.resolution || pull.submitting || pull.operation?.phase === 'downloading'}
            onClick={() => void pull.handleSubmit(false)}
          >
            Pull
          </Button>
          {onPullAndMount && (
            <Button
              type="button"
              data-testid="image-pull-submit-and-mount"
              disabled={
                !pull.resolution || pull.submitting || pull.operation?.phase === 'downloading'
              }
              onClick={() => void pull.handleSubmit(true)}
            >
              Pull and mount
            </Button>
          )}
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
