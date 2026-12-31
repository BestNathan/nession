import { useEffect, useState } from 'react';
import type { FileOps } from '@/capabilities/files';
import type { CapabilityFocus } from '@/app/workspace/workspaceContext';
import { resolveTerminalFileReference } from '@/app/workspace/terminalFileReference';

export interface WebFilesFocusTarget {
  /** Source-canonical path resolved against the Session CWD at activation time. */
  path: string;
  entryKind: 'file' | 'directory';
  name: string;
  size: number;
  line?: number;
  column?: number;
}

export interface WebFilesFocusHandoffParams {
  focus: CapabilityFocus | undefined;
  fileOps: FileOps | null;
  sessionId: string | undefined;
  onFocusConsumed: (() => void) | undefined;
  onOpenFile: (target: WebFilesFocusTarget) => void;
  onOpenDirectory?: (target: WebFilesFocusTarget) => void;
}

/**
 * Web's Terminal → Files handoff (#3187, #5828 SC-06).
 *
 * Resolves both files and directories against the active Session's bound
 * FileOps. Directories route to `onOpenDirectory` so FileBrowser expands and
 * focuses them cleanly instead of rejecting them as non-files.
 */
export function useFilesWebFocusHandoff({
  focus,
  fileOps,
  sessionId,
  onFocusConsumed,
  onOpenFile,
  onOpenDirectory,
}: WebFilesFocusHandoffParams): string | null {
  const [handoffError, setHandoffError] = useState<string | null>(null);

  const path = focus?.capabilityId === 'files' ? focus.resourceId : undefined;
  const line = focus?.line;
  const column = focus?.column;
  const entryKind = focus?.entryKind;
  const resolved = focus?.resolved === true;
  const handoffKey = path
    ? `${sessionId ?? ''}:${path}:${entryKind ?? ''}:${line ?? ''}:${column ?? ''}:${resolved ? 'r' : 'c'}`
    : null;

  useEffect(() => {
    if (handoffKey && !fileOps) {
      onFocusConsumed?.();
    }
  }, [handoffKey, fileOps, onFocusConsumed]);

  useEffect(() => {
    if (!handoffKey || !path || !fileOps || !sessionId) {
      return;
    }
    let cancelled = false;
    void (async () => {
      try {
        const resolution = await resolveTerminalFileReference(fileOps, sessionId, {
          path,
          line,
          column,
          ...(resolved ? { resolved: true } : {}),
          allowDirectory: true,
        });
        if (cancelled) {
          return;
        }
        if (!resolution.ok) {
          setHandoffError(resolution.reason);
          onFocusConsumed?.();
          return;
        }
        setHandoffError(null);
        const { target } = resolution;
        const focusTarget: WebFilesFocusTarget = {
          path: target.path,
          entryKind: target.entryKind,
          name: target.name,
          size: target.size,
          line: target.line,
          column: target.column,
        };
        if (target.entryKind === 'directory') {
          onOpenDirectory?.(focusTarget);
        } else {
          onOpenFile(focusTarget);
        }
        onFocusConsumed?.();
      } catch {
        if (!cancelled) {
          setHandoffError('Could not open file — connection to the agent was interrupted.');
          onFocusConsumed?.();
        }
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [handoffKey, path, line, column, resolved, fileOps, sessionId, onFocusConsumed, onOpenFile, onOpenDirectory]);

  return handoffError;
}
