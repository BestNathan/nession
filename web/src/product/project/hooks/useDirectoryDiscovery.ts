import { useCallback, useEffect, useRef, useState } from 'react';
import { agentDirectoryApi } from '@/product/agent';
import { typedParent } from '@/product/project/model/directoryPath';
import type { FileEntry } from '@/generated/protocol/core/server-agent-directory-list/v1';

const SUGGESTION_DEBOUNCE_MS = 280;
export const DIRECTORY_SUGGESTION_LIMIT = 8;
export const DIRECTORY_BROWSE_LIMIT = 500;

export type SuggestionsState = 'idle' | 'loading' | 'ready' | 'error';

/**
 * Bounded, Agent-scoped autocomplete for a typed path.
 *
 * Every request is fenced by a local sequence and the transport identity: a
 * reply that crossed an edit, a row switch or a reconnect publishes nothing.
 */
export function useDirectorySuggestions({
  agentId,
  path,
  enabled,
}: {
  agentId: string;
  path: string;
  enabled: boolean;
}) {
  const [suggestions, setSuggestions] = useState<FileEntry[]>([]);
  const [state, setState] = useState<SuggestionsState>('idle');
  const [activeIndex, setActiveIndex] = useState(-1);
  const request = useRef(0);

  const clear = useCallback(() => {
    request.current += 1;
    setSuggestions([]);
    setState('idle');
    setActiveIndex(-1);
  }, []);

  useEffect(() => {
    const split = typedParent(path);
    if (!enabled || !agentId || !split) {
      setSuggestions([]);
      setState('idle');
      return;
    }
    const sequence = ++request.current;
    const connectionKey = agentDirectoryApi.connectionKey();
    let cancelled = false;
    setState('loading');
    const timer = window.setTimeout(() => {
      void agentDirectoryApi
        .listDirectories(agentId, split.parent, DIRECTORY_BROWSE_LIMIT)
        .then((listing) => {
          if (cancelled || sequence !== request.current) {
            return;
          }
          if (agentDirectoryApi.connectionKey() !== connectionKey) {
            return;
          }
          const base = split.base.toLowerCase();
          const matches = listing.entries
            .filter(
              (entry) =>
                entry.is_dir &&
                entry.name.toLowerCase().startsWith(base) &&
                entry.name !== split.base,
            )
            .slice(0, DIRECTORY_SUGGESTION_LIMIT);
          setSuggestions(matches);
          setActiveIndex(matches.length > 0 ? 0 : -1);
          setState('ready');
        })
        .catch(() => {
          if (cancelled || sequence !== request.current) {
            return;
          }
          setSuggestions([]);
          setState('error');
        });
    }, SUGGESTION_DEBOUNCE_MS);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [agentId, path, enabled]);

  useEffect(() => {
    return agentDirectoryApi.onConnectionChange(clear);
  }, [clear]);

  return { suggestions, state, activeIndex, setActiveIndex, clear };
}

export interface BrowseState {
  path: string;
  entries: FileEntry[];
  truncated: boolean;
  loading: boolean;
  error: string | null;
}

const EMPTY_BROWSE: BrowseState = {
  path: '',
  entries: [],
  truncated: false,
  loading: false,
  error: null,
};

function errorText(cause: unknown): string {
  return cause instanceof Error ? cause.message : 'Directory could not be listed';
}

/**
 * Explicit level-by-level directory browse for one Agent.
 *
 * The browse path is independent of the field until `Use this directory`;
 * Cancel leaves the declaration untouched. Loading a folder is itself fenced,
 * so rapid Up/down navigation cannot publish an older folder's entries.
 */
export function useDirectoryBrowse(agentId: string) {
  const [open, setOpen] = useState(false);
  const [state, setState] = useState<BrowseState>(EMPTY_BROWSE);
  const request = useRef(0);

  const load = useCallback(
    (targetPath: string) => {
      if (!agentId) {
        setState({
          ...EMPTY_BROWSE,
          path: targetPath,
          error: 'Choose an Agent first.',
        });
        return;
      }
      const sequence = ++request.current;
      const connectionKey = agentDirectoryApi.connectionKey();
      setState({
        path: targetPath,
        entries: [],
        truncated: false,
        loading: true,
        error: null,
      });
      void agentDirectoryApi
        .listDirectories(agentId, targetPath, DIRECTORY_BROWSE_LIMIT)
        .then((listing) => {
          if (
            sequence !== request.current ||
            agentDirectoryApi.connectionKey() !== connectionKey
          ) {
            return;
          }
          setState({
            path: listing.path,
            entries: listing.entries,
            truncated: listing.truncated,
            loading: false,
            error: null,
          });
        })
        .catch((cause: unknown) => {
          if (sequence !== request.current) {
            return;
          }
          setState((current) => ({
            ...current,
            loading: false,
            error: errorText(cause),
          }));
        });
    },
    [agentId],
  );

  const openAt = useCallback(
    (start: string) => {
      setOpen(true);
      load(start);
    },
    [load],
  );

  const close = useCallback(() => setOpen(false), []);

  // A different Agent is a different filesystem view: an answer requested
  // while the row named the previous Agent must not populate this browser.
  useEffect(() => {
    request.current += 1;
    setOpen(false);
    setState(EMPTY_BROWSE);
  }, [agentId]);

  useEffect(() => {
    return agentDirectoryApi.onConnectionChange(() => {
      request.current += 1;
      setOpen(false);
      setState(EMPTY_BROWSE);
    });
  }, []);

  return { open, state, openAt, load, close };
}
