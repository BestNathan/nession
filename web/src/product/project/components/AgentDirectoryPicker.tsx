import { useCallback, useRef, useState } from 'react';
import { AlertCircle, CheckCircle2, Folder, FolderOpen, Loader2 } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { Label } from '@/components/ui/label';
import { Textarea } from '@/components/ui/textarea';
import { cn } from '@/shared/lib/utils';
import { chromeSansRole } from '@/shared/typography/chromeRoles';
import { childPath, typedParent } from '@/product/project/model/directoryPath';
import {
  locationVerificationMessage,
  type LocationVerification,
} from '@/product/project/model/locationVerification';
import {
  useDirectoryBrowse,
  useDirectorySuggestions,
} from '@/product/project/hooks/useDirectoryDiscovery';
import type { ProjectLocationDraft } from '@/product/project/types';
import type { FileEntry } from '@/generated/protocol/core/server-agent-directory-list/v1';
import { DirectoryBrowserPanel } from './DirectoryBrowserPanel';
import { DirectorySuggestions } from './DirectorySuggestions';

function DirectoryStatus({
  id,
  index,
  verification,
  agentLabel,
}: {
  id: string;
  index: number;
  verification: LocationVerification;
  agentLabel: string;
}) {
  const Icon =
    verification.status === 'checking'
      ? Loader2
      : verification.status === 'verified'
        ? CheckCircle2
        : verification.status === 'invalid'
          ? AlertCircle
          : Folder;
  return (
    <p
      id={id}
      data-testid={`project-location-status-${index}`}
      aria-live="polite"
      className={cn(
        'flex items-center gap-[var(--nession-rhythm-field-stack)]',
        verification.status === 'invalid' ? 'text-destructive' : 'text-muted-foreground',
        chromeSansRole('caption'),
      )}
    >
      <Icon
        className={cn(
          'size-[var(--nession-shell-space-3)] shrink-0',
          verification.status === 'checking' && 'animate-spin',
        )}
        aria-hidden
      />
      <span className="min-w-0 break-words">
        {locationVerificationMessage(verification, agentLabel)}
      </span>
    </p>
  );
}

function PickerHeader({
  idPrefix,
  index,
  stacked,
  disabled,
  browseOpen,
  onToggleBrowse,
}: {
  idPrefix: string;
  index: number;
  stacked: boolean;
  disabled: boolean;
  browseOpen: boolean;
  onToggleBrowse: () => void;
}) {
  return (
    <div className="flex items-end justify-between gap-[var(--nession-shell-space-2)]">
      <Label htmlFor={`${idPrefix}-location-path-${index}`}>Directory</Label>
      <Button
        type="button"
        variant="ghost"
        size="sm"
        data-testid={`project-location-browse-${index}`}
        aria-expanded={browseOpen}
        onClick={onToggleBrowse}
        disabled={disabled}
        className={cn(
          'shrink-0',
          stacked
            ? 'min-h-[length:var(--nession-control-md)]'
            : 'min-h-[length:var(--nession-control-sm)]',
        )}
      >
        <FolderOpen className="size-[var(--nession-shell-space-4)]" aria-hidden />
        Browse
      </Button>
    </div>
  );
}

function usePickerInteractions({
  location,
  path,
  agentId,
  verification,
  browse,
  suggestions,
  wrapperRef,
  setFocused,
  onChange,
  onVerify,
}: {
  location: ProjectLocationDraft;
  path: string;
  agentId: string;
  verification: LocationVerification;
  browse: ReturnType<typeof useDirectoryBrowse>;
  suggestions: ReturnType<typeof useDirectorySuggestions>;
  wrapperRef: React.RefObject<HTMLDivElement | null>;
  setFocused: (focused: boolean) => void;
  onChange: (patch: Partial<ProjectLocationDraft>) => void;
  onVerify: (location: ProjectLocationDraft) => void;
}) {
  const commit = useCallback(
    (nextPath: string) => {
      browse.close();
      suggestions.clear();
      setFocused(false);
      onChange({ path: nextPath });
      onVerify({ ...location, path: nextPath });
    },
    [browse, suggestions, setFocused, onChange, onVerify, location],
  );

  const verifyCurrent = useCallback(() => {
    suggestions.setActiveIndex(-1);
    onVerify(location);
  }, [suggestions, onVerify, location]);

  const handleBlur = (event: React.FocusEvent<HTMLDivElement>) => {
    const next = event.relatedTarget as Node | null;
    if (next && wrapperRef.current?.contains(next)) {
      return;
    }
    setFocused(false);
    suggestions.clear();
    // Re-read only when this exact pair has no settled answer. Moving focus to
    // another control (including Project submit) must not replace an answer
    // the user can already see, and Enter/direct actions remain the explicit
    // retry path after an error.
    if (agentId && path && verification.status === 'idle') {
      verifyCurrent();
    }
  };

  const handleKeyDown = (event: React.KeyboardEvent<HTMLDivElement>) => {
    if (event.key === 'Escape') {
      if (browse.open) {
        event.preventDefault();
        browse.close();
      } else if (suggestions.suggestions.length > 0) {
        event.preventDefault();
        suggestions.clear();
      }
      return;
    }
    if (browse.open) {
      return;
    }
    if (event.key === 'ArrowDown' && suggestions.suggestions.length > 0) {
      event.preventDefault();
      suggestions.setActiveIndex(
        (currentIndex) => (currentIndex + 1) % suggestions.suggestions.length,
      );
      return;
    }
    if (event.key === 'ArrowUp' && suggestions.suggestions.length > 0) {
      event.preventDefault();
      suggestions.setActiveIndex((currentIndex) =>
        currentIndex <= 0 ? suggestions.suggestions.length - 1 : currentIndex - 1,
      );
      return;
    }
    if (event.key === 'Enter' && !event.shiftKey) {
      event.preventDefault();
      const active = suggestions.suggestions[suggestions.activeIndex];
      if (active) {
        commit(childPath(typedParent(location.path)?.parent ?? '/', active));
      } else {
        verifyCurrent();
      }
    }
  };

  return { commit, handleBlur, handleKeyDown };
}

/**
 * Agent-scoped directory picker (#4869).
 *
 * One reusable control for Project locations on Web and App. The field stays a
 * plain textarea: autocomplete, Browse and manual paste all write the same
 * single absolute path, and only the row's current `(agent_id, path)` can
 * publish status. Suggestions and Browse are bounded reads; this control never
 * creates, reads or writes a file.
 */
interface AgentDirectoryPickerProps {
  location: ProjectLocationDraft;
  index: number;
  agentLabel: string;
  verification?: LocationVerification;
  disabled: boolean;
  idPrefix: string;
  stacked: boolean;
  onChange: (patch: Partial<ProjectLocationDraft>) => void;
  onVerify: (location: ProjectLocationDraft) => void;
}

export function AgentDirectoryPicker({
  location,
  index,
  agentLabel,
  verification,
  disabled,
  idPrefix,
  stacked,
  onChange,
  onVerify,
}: AgentDirectoryPickerProps) {
  const agentId = location.agent_id.trim();
  const path = location.path.trim();
  const [focused, setFocused] = useState(false);
  const wrapperRef = useRef<HTMLDivElement>(null);
  const browse = useDirectoryBrowse(agentId);
  const suggestions = useDirectorySuggestions({
    agentId,
    path: location.path,
    enabled: focused && !browse.open,
  });
  const current =
    verification && verification.agent_id === agentId && verification.path === path
      ? verification
      : { status: 'idle' as const, kind: null, detail: '', agent_id: agentId, path };
  const { commit, handleBlur, handleKeyDown } = usePickerInteractions({
    location,
    path,
    agentId,
    verification: current,
    browse,
    suggestions,
    wrapperRef,
    setFocused,
    onChange,
    onVerify,
  });
  const showSuggestions =
    focused &&
    !browse.open &&
    suggestions.state === 'ready' &&
    suggestions.suggestions.length > 0;
  const listId = `${idPrefix}-location-suggestions-${index}`;
  const statusId = `${idPrefix}-location-status-${index}`;
  return (
    <div
      ref={wrapperRef}
      className="flex min-w-0 flex-[2] flex-col gap-[var(--nession-shell-space-2)]"
      onBlur={handleBlur}
      onKeyDown={handleKeyDown}
      data-testid={`project-location-picker-${index}`}
    >
      <PickerHeader
        idPrefix={idPrefix}
        index={index}
        stacked={stacked}
        disabled={disabled || !agentId}
        browseOpen={browse.open}
        onToggleBrowse={() =>
          browse.open ? browse.close() : browse.openAt(location.path.trim() || '/')
        }
      />
      <div className="relative min-w-0">
        <Textarea
          id={`${idPrefix}-location-path-${index}`}
          value={location.path}
          onChange={(event) => onChange({ path: event.target.value })}
          onFocus={() => setFocused(true)}
          placeholder="/Users/you/code/project"
          disabled={disabled}
          autoComplete="off"
          role="combobox"
          aria-expanded={showSuggestions}
          aria-controls={listId}
          aria-autocomplete="list"
          aria-describedby={statusId}
          rows={1}
          variant="field"
          className="break-all"
        />
        {showSuggestions ? (
          <DirectorySuggestions
            id={listId}
            index={index}
            agentLabel={agentLabel}
            stacked={stacked}
            suggestions={suggestions.suggestions}
            activeIndex={suggestions.activeIndex}
            onSelect={(entry: FileEntry) =>
              commit(childPath(typedParent(location.path)?.parent ?? '/', entry))
            }
          />
        ) : null}
      </div>
      <DirectoryStatus
        id={statusId}
        index={index}
        verification={current}
        agentLabel={agentLabel}
      />
      {browse.open ? (
        <DirectoryBrowserPanel
          index={index}
          stacked={stacked}
          state={browse.state}
          onLoad={browse.load}
          onClose={() => browse.close()}
          onUse={() => commit(browse.state.path || '/')}
        />
      ) : null}
    </div>
  );
}
