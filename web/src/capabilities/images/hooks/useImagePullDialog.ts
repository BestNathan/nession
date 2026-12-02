import { useEffect, useRef, useState } from 'react';
import { imagesApi } from '../ImagesPlugin';
import type { ImagePullResolution } from '@/generated/protocol/core/server-image-pull-resolve/v1';
import type { ImagePullOperation } from '@/generated/protocol/core/server-image-pull-get/v1';

interface PollParams {
  opId: string;
  shouldMount: boolean;
  pollTimer: React.MutableRefObject<number | null>;
  onUpdate: (op: ImagePullOperation) => void;
  onReady: (op: ImagePullOperation, shouldMount: boolean) => void;
  onError: (msg: string) => void;
}

function schedulePullPoll(params: PollParams) {
  params.pollTimer.current = window.setTimeout(async () => {
    try {
      const res = await imagesApi.pullGet(params.opId);
      if (!res.success || !res.operation) {
        params.onError(res.error ?? 'Failed to observe pull operation');
        return;
      }
      params.onUpdate(res.operation);
      if (res.operation.phase === 'ready') {
        params.onReady(res.operation, params.shouldMount);
        return;
      }
      if (res.operation.phase === 'failed' || res.operation.phase === 'cancelled') {
        params.onError(res.operation.error ?? `Pull ${res.operation.phase}`);
        return;
      }
      schedulePullPoll(params);
    } catch (err) {
      params.onError(err instanceof Error ? err.message : 'Failed to poll pull progress');
    }
  }, 600);
}

async function resolvePullMetadata(
  reference: string,
  platform: string,
  localRepo: string,
  localTag: string,
): Promise<{ resolution?: ImagePullResolution; error?: string }> {
  if (!reference.trim()) {
    return {
      error: 'Enter a full OCI reference, e.g. ghcr.io/bestnathan/nession-toolchain:gh-2.105.0',
    };
  }
  try {
    const res = await imagesApi.pullResolve({
      reference: reference.trim(),
      platform,
      credential_ref: null,
      local_repository: localRepo.trim() || null,
      local_tag: localTag.trim() || null,
    });
    if (res.success && res.resolution) {
      return { resolution: res.resolution };
    }
    return { error: res.error ?? 'Failed to resolve OCI image metadata' };
  } catch (err) {
    return { error: err instanceof Error ? err.message : 'Resolve request failed' };
  }
}

export function useImagePullDialog({
  open,
  defaultPlatform,
  onOpenChange,
  onPulled,
  onPullAndMount,
}: {
  open: boolean;
  defaultPlatform: string;
  onOpenChange: (open: boolean) => void;
  onPulled?: () => void;
  onPullAndMount?: (manifestDigest: string) => void;
}) {
  const [reference, setReference] = useState('');
  const [platform, setPlatform] = useState(defaultPlatform);
  const [localRepo, setLocalRepo] = useState('');
  const [localTag, setLocalTag] = useState('');
  const [resolving, setResolving] = useState(false);
  const [resolution, setResolution] = useState<ImagePullResolution | null>(null);
  const [confirmOverwrite, setConfirmOverwrite] = useState(false);
  const [operation, setOperation] = useState<ImagePullOperation | null>(null);
  const [mountAfterPull, setMountAfterPull] = useState(false);
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const pollTimer = useRef<number | null>(null);

  useEffect(() => {
    if (!open) {
      if (pollTimer.current !== null) {
        window.clearTimeout(pollTimer.current);
        pollTimer.current = null;
      }
      return;
    }
    setReference('');
    setPlatform(defaultPlatform);
    setLocalRepo('');
    setLocalTag('');
    setResolution(null);
    setConfirmOverwrite(false);
    setOperation(null);
    setMountAfterPull(false);
    setError(null);
    return () => {
      if (pollTimer.current !== null) {
        window.clearTimeout(pollTimer.current);
      }
    };
  }, [open, defaultPlatform]);

  const finishReady = (op: ImagePullOperation, shouldMount: boolean) => {
    onPulled?.();
    if (shouldMount && op.manifest_digest && onPullAndMount) {
      onOpenChange(false);
      onPullAndMount(op.manifest_digest);
    }
  };

  const handleResolve = async () => {
    setResolving(true);
    setError(null);
    setResolution(null);
    setOperation(null);
    setConfirmOverwrite(false);
    const outcome = await resolvePullMetadata(reference, platform, localRepo, localTag);
    if (outcome.resolution) {
      setResolution(outcome.resolution);
      setLocalRepo(outcome.resolution.suggested_repository);
      setLocalTag(outcome.resolution.suggested_tag);
    } else {
      setError(outcome.error ?? 'Resolve failed');
    }
    setResolving(false);
  };

  const tagConflict =
    resolution !== null &&
    Boolean(resolution.existing_tag_digest) &&
    resolution.existing_tag_digest !== resolution.selected_manifest_digest;

  const handleSubmit = async (shouldMount: boolean) => {
    if (!resolution) { return; }
    if (tagConflict && !confirmOverwrite) {
      setError('Confirm replacing the existing local tag before pulling.');
      return;
    }
    setSubmitting(true);
    setError(null);
    setMountAfterPull(shouldMount);
    try {
      const requestId = `pull-req-${Date.now()}-${Math.random().toString(36).slice(2, 10)}`;
      const res = await imagesApi.pullSubmit({
        request_id: requestId,
        resolution_id: resolution.resolution_id,
        local_repository: localRepo.trim() || resolution.suggested_repository,
        local_tag: localTag.trim() || resolution.suggested_tag,
        expected_tag_digest: tagConflict ? resolution.existing_tag_digest : null,
      });
      if (!res.success || !res.operation_id || !res.operation) {
        setError(res.error ?? 'Failed to submit OCI pull');
        return;
      }
      setOperation(res.operation);
      if (res.operation.phase === 'ready') {
        finishReady(res.operation, shouldMount);
      } else {
        schedulePullPoll({
          opId: res.operation_id, shouldMount, pollTimer,
          onUpdate: setOperation, onReady: finishReady, onError: setError,
        });
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Submit request failed');
    } finally {
      setSubmitting(false);
    }
  };

  return {
    reference, setReference, platform, setPlatform, localRepo, setLocalRepo, localTag, setLocalTag,
    resolving, resolution, confirmOverwrite, setConfirmOverwrite, operation, mountAfterPull,
    submitting, error, tagConflict, handleResolve, handleSubmit,
  };
}
