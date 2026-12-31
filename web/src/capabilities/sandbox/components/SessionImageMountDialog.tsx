import { useEffect, useState } from 'react';
import { Check, Copy, HardDrive, Loader2, RefreshCw } from 'lucide-react';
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
import { imagesApi, shortDigest } from '@/capabilities/images';
import type { ImageLibraryEntry } from '@/generated/protocol/core/server-image-library-list/v1';
import type {
  SessionImageMountResponse,
  SessionImageMountResult,
} from '@/generated/protocol/core/server-session-image-mount/v1';
import { chromeMonoRole, chromeSansRole } from '@/shared/typography/chromeRoles';
import { cn } from '@/shared/lib/utils';

interface SessionImageMountDialogProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  initialDigest?: string | null;
  onMount: (request: {
    imageDigest: string;
    alias?: string;
    requestId?: string;
  }) => Promise<SessionImageMountResponse>;
}

function MountSuccessView({
  result,
  copied,
  onCopy,
  onClose,
}: {
  result: SessionImageMountResult;
  copied: boolean;
  onCopy: () => void;
  onClose: () => void;
}) {
  return (
    <>
      <DialogBody
        data-testid="session-image-mount-success"
        className="flex flex-col gap-[var(--nession-shell-space-3)]"
      >
        <div className="flex flex-col gap-[var(--nession-shell-space-2)] rounded-[var(--nession-radius-control)] border border-border bg-muted/40 p-[var(--nession-shell-space-3)]">
          <div className={cn('text-muted-foreground', chromeSansRole('caption'))}>
            Agent-local read-only path
          </div>
          <div className="flex items-center justify-between gap-[var(--nession-rhythm-inline)]">
            <code
              data-testid="session-image-mount-path"
              className={cn('break-all text-foreground', chromeMonoRole('code'))}
            >
              {result.access_path}
            </code>
            <Button
              type="button"
              size="sm"
              variant="outline"
              data-testid="session-image-mount-copy"
              onClick={() => onCopy()}
            >
              {copied ? <Check aria-hidden="true" /> : <Copy aria-hidden="true" />}
              {copied ? 'Copied' : 'Copy'}
            </Button>
          </div>
          <div className={cn('text-muted-foreground', chromeSansRole('caption'))}>
            Physical mount:{' '}
            <span className={chromeMonoRole('code')}>{shortDigest(result.mount_digest)}</span> ·
            Temporary lease (released explicitly or when this Session ends)
          </div>
        </div>
      </DialogBody>
      <DialogFooter>
        <Button type="button" onClick={() => onClose()}>
          Done
        </Button>
      </DialogFooter>
    </>
  );
}

function ImageSelectField({
  entries,
  loadingList,
  selectedDigest,
  onDigestChange,
}: {
  entries: ImageLibraryEntry[];
  loadingList: boolean;
  selectedDigest: string;
  onDigestChange: (value: string) => void;
}) {
  return (
    <div className="flex flex-col gap-[var(--nession-shell-space-1)]">
      <label
        htmlFor="session-mount-image-select"
        className={cn('text-foreground', chromeSansRole('secondary'))}
      >
        Image
      </label>
      {loadingList ? (
        <div
          className={cn(
            'flex items-center gap-[var(--nession-rhythm-inline)] text-muted-foreground',
            chromeSansRole('caption'),
          )}
        >
          <Loader2 className="animate-spin" aria-hidden="true" />
          Loading ready images...
        </div>
      ) : entries.length > 0 ? (
        <select
          id="session-mount-image-select"
          data-testid="session-mount-image-select"
          value={selectedDigest}
          onChange={(e) => onDigestChange(e.target.value)}
          className={cn(
            'w-full rounded-[var(--nession-radius-control)] border border-input bg-background px-[var(--nession-shell-space-2)] py-[var(--nession-shell-space-2)] text-foreground',
            chromeSansRole('secondary'),
          )}
        >
          <option value="">Select an image...</option>
          {entries.map((entry) => {
            const digest = entry.manifest_digest ?? entry.image.digest ?? '';
            const label =
              entry.tags.length > 0
                ? `${entry.repository}:${entry.tags[0]} (${shortDigest(digest)})`
                : `${entry.repository || 'image'} (${shortDigest(digest)})`;
            return (
              <option key={digest} value={digest}>
                {label}
                {entry.platform ? ` · ${entry.platform}` : ''}
              </option>
            );
          })}
        </select>
      ) : (
        <Input
          id="session-mount-image-select"
          data-testid="session-mount-image-digest-input"
          placeholder="sha256:..."
          value={selectedDigest}
          onChange={(e) => onDigestChange(e.target.value)}
        />
      )}
    </div>
  );
}

function MountFormView({
  entries,
  loadingList,
  selectedDigest,
  alias,
  submitting,
  error,
  onDigestChange,
  onAliasChange,
  onCancel,
  onSubmit,
}: {
  entries: ImageLibraryEntry[];
  loadingList: boolean;
  selectedDigest: string;
  alias: string;
  submitting: boolean;
  error: string | null;
  onDigestChange: (value: string) => void;
  onAliasChange: (value: string) => void;
  onCancel: () => void;
  onSubmit: () => void;
}) {
  return (
    <>
      <DialogBody className="flex flex-col gap-[var(--nession-shell-space-3)]">
        <ImageSelectField
          entries={entries}
          loadingList={loadingList}
          selectedDigest={selectedDigest}
          onDigestChange={onDigestChange}
        />
        <div className="flex flex-col gap-[var(--nession-shell-space-1)]">
          <label
            htmlFor="session-mount-alias-input"
            className={cn('text-foreground', chromeSansRole('secondary'))}
          >
            Optional alias (safe single name under Session mounts directory)
          </label>
          <Input
            id="session-mount-alias-input"
            data-testid="session-mount-alias-input"
            placeholder="Default: canonical read-only mount path"
            value={alias}
            onChange={(e) => onAliasChange(e.target.value)}
          />
          <p className={cn('text-muted-foreground', chromeSansRole('caption'))}>
            Native host mount is read-only and does not provide namespace isolation or modify
            PATH/ENV.
          </p>
        </div>
        {error && <OperationError testId="session-mount-error">{error}</OperationError>}
      </DialogBody>
      <DialogFooter>
        <Button type="button" variant="outline" disabled={submitting} onClick={() => onCancel()}>
          Cancel
        </Button>
        <Button
          type="button"
          data-testid="session-mount-submit"
          disabled={submitting || !selectedDigest.trim()}
          onClick={() => onSubmit()}
        >
          {submitting ? (
            <>
              <Loader2 className="animate-spin" aria-hidden="true" />
              Preparing &amp; Mounting...
            </>
          ) : error ? (
            <>
              <RefreshCw aria-hidden="true" />
              Retry Mount
            </>
          ) : (
            'Mount'
          )}
        </Button>
      </DialogFooter>
    </>
  );
}

function useReadyLibraryEntries(
  open: boolean,
  initialDigest: string | null | undefined,
  onDefaultSelect: (digest: string) => void,
) {
  const [entries, setEntries] = useState<ImageLibraryEntry[]>([]);
  const [loadingList, setLoadingList] = useState(false);

  useEffect(() => {
    if (!open) {
      return;
    }
    let cancelled = false;
    setLoadingList(true);
    imagesApi
      .listLibrary({ offset: 0, limit: 50 })
      .then((page) => {
        if (cancelled) {
          return;
        }
        const ready = page.entries.filter(
          (e) => e.image.status === 'ready' && (e.manifest_digest || e.image.digest),
        );
        setEntries(ready);
        if (!initialDigest && ready.length > 0) {
          onDefaultSelect(ready[0].manifest_digest ?? ready[0].image.digest ?? '');
        }
      })
      .catch(() => {
        if (!cancelled) {
          setEntries([]);
        }
      })
      .finally(() => {
        if (!cancelled) {
          setLoadingList(false);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [open, initialDigest, onDefaultSelect]);

  return { entries, loadingList };
}

/**
 * Shared Image Mount picker (#4887) reachable from both Library row ("Mount")
 * and Mounts ("Add mount").
 */
export function SessionImageMountDialog({
  open,
  onOpenChange,
  initialDigest,
  onMount,
}: SessionImageMountDialogProps) {
  const [selectedDigest, setSelectedDigest] = useState(initialDigest ?? '');
  const [alias, setAlias] = useState('');
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [result, setResult] = useState<SessionImageMountResult | null>(null);
  const [copied, setCopied] = useState(false);
  const [requestId, setRequestId] = useState<string | null>(null);

  const { entries, loadingList } = useReadyLibraryEntries(open, initialDigest, setSelectedDigest);

  useEffect(() => {
    if (!open) {
      return;
    }
    setSelectedDigest(initialDigest ?? '');
    setAlias('');
    setError(null);
    setResult(null);
    setCopied(false);
    setRequestId(null);
  }, [open, initialDigest]);

  const handleSubmit = async () => {
    const digest = selectedDigest.trim();
    if (!digest) {
      setError('Select an immutable image digest to mount.');
      return;
    }
    const idempotencyKey =
      requestId ?? `mnt-req-${Date.now()}-${Math.random().toString(36).slice(2, 10)}`;
    setRequestId(idempotencyKey);
    setSubmitting(true);
    setError(null);
    try {
      const res = await onMount({
        imageDigest: digest,
        alias: alias.trim() || undefined,
        requestId: idempotencyKey,
      });
      if (res.success && res.mount) {
        setResult(res.mount);
      } else {
        setError(res.error ?? 'Mount failed');
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Mount request failed');
    } finally {
      setSubmitting(false);
    }
  };

  const handleCopyPath = async () => {
    if (!result?.access_path) {
      return;
    }
    try {
      await navigator.clipboard.writeText(result.access_path);
      setCopied(true);
      setTimeout(() => setCopied(false), 1500);
    } catch {
      // Clipboard may be unavailable
    }
  };

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent size="standard" data-testid="session-image-mount-dialog">
        <DialogHeader>
          <DialogTitle className="flex items-center gap-[var(--nession-rhythm-inline)]">
            <HardDrive aria-hidden="true" />
            Mount EROFS Image (Read-only)
          </DialogTitle>
          <DialogDescription>
            Temporarily expose an authorized EROFS image as a local read-only directory on this
            Session&apos;s Agent. No Sandbox entry or Session restart required.
          </DialogDescription>
        </DialogHeader>
        {result ? (
          <MountSuccessView
            result={result}
            copied={copied}
            onCopy={() => void handleCopyPath()}
            onClose={() => onOpenChange(false)}
          />
        ) : (
          <MountFormView
            entries={entries}
            loadingList={loadingList}
            selectedDigest={selectedDigest}
            alias={alias}
            submitting={submitting}
            error={error}
            onDigestChange={setSelectedDigest}
            onAliasChange={setAlias}
            onCancel={() => onOpenChange(false)}
            onSubmit={() => void handleSubmit()}
          />
        )}
      </DialogContent>
    </Dialog>
  );
}
