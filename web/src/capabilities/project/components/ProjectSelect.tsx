import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
} from '@/components/ui/select';
import { cn } from '@/shared/lib/utils';
import type { Project } from '@/product/project/types';

const NONE_VALUE = '__nession_project_none__';
const LOADING_VALUE = '__nession_project_loading__';
const EMPTY_VALUE = '__nession_project_empty__';

export interface ProjectSelectProps {
  /** Canonical `project_id`, or `""` / `null` / `undefined` when unset. */
  value: string | null | undefined;
  /** Emits canonical `project_id`, or `""` when cleared via `allowNone`. */
  onChange: (projectId: string) => void;
  projects: readonly Project[] | undefined;
  loading?: boolean;
  disabled?: boolean;
  allowNone?: boolean;
  noneLabel?: string;
  placeholder?: string;
  /** Label shown for an orphan/unavailable `project_id` retained on edit. */
  unavailableLabel?: string | ((projectId: string) => string);
  id?: string;
  testId?: string;
  valueTestId?: string;
  size?: 'sm' | 'default' | 'content' | 'field';
  ariaLabel?: string;
  className?: string;
}

function resolveUnavailableText(
  projectId: string,
  unavailableLabel: ProjectSelectProps['unavailableLabel'],
): string {
  if (typeof unavailableLabel === 'function') {
    return unavailableLabel(projectId);
  }
  return unavailableLabel ?? `${projectId} (unavailable)`;
}

function computeSelectState({
  value,
  projects,
  loading,
  allowNone,
  noneLabel,
  placeholder,
  unavailableLabel,
}: {
  value: string | null | undefined;
  projects: readonly Project[] | undefined;
  loading: boolean;
  allowNone: boolean;
  noneLabel: string;
  placeholder: string;
  unavailableLabel: ProjectSelectProps['unavailableLabel'];
}) {
  const normalizedValue = value?.trim() ? value : '';
  const list = projects ?? [];
  const matched = normalizedValue
    ? list.find((project) => project.project_id === normalizedValue)
    : undefined;
  const isOrphan = Boolean(normalizedValue && !matched && !loading);
  const unavailableText = normalizedValue
    ? resolveUnavailableText(normalizedValue, unavailableLabel)
    : '';
  const loadingEmpty = loading && list.length === 0;

  let displayLabel: string;
  if (normalizedValue) {
    displayLabel = matched ? matched.name : loading ? 'Loading projects…' : unavailableText;
  } else if (loadingEmpty) {
    displayLabel = 'Loading projects…';
  } else if (allowNone) {
    displayLabel = noneLabel;
  } else if (list.length === 0) {
    displayLabel = 'No projects available';
  } else {
    displayLabel = placeholder;
  }

  return {
    normalizedValue,
    list,
    isOrphan,
    unavailableText,
    loadingEmpty,
    displayLabel,
    isPlaceholder: !normalizedValue && !allowNone,
    selectValue: normalizedValue || (allowNone ? NONE_VALUE : null),
  };
}

/**
 * Reusable Project picker backed by the canonical shadcn `<Select>` (#5850).
 * Displays `project.name`, emits canonical `project.project_id`, supports
 * required and optional (`allowNone`) modes, and preserves orphan/unavailable
 * `project_id` values on edit without silently clearing them.
 */
export function ProjectSelect({
  value,
  onChange,
  projects,
  loading = false,
  disabled = false,
  allowNone = false,
  noneLabel = 'No Project',
  placeholder = 'Select a Project…',
  unavailableLabel,
  id,
  testId,
  valueTestId,
  size = 'field',
  ariaLabel,
  className,
}: ProjectSelectProps) {
  const state = computeSelectState({
    value,
    projects,
    loading,
    allowNone,
    noneLabel,
    placeholder,
    unavailableLabel,
  });

  const handleValueChange = (next: string | null) => {
    if (next === null || next === LOADING_VALUE || next === EMPTY_VALUE) {
      return;
    }
    onChange(next === NONE_VALUE ? '' : next);
  };

  return (
    <Select
      value={state.selectValue}
      onValueChange={handleValueChange}
      disabled={disabled}
    >
      <SelectTrigger
        id={id}
        data-testid={testId}
        size={size}
        aria-label={ariaLabel}
        className={cn('w-full', className)}
      >
        <span
          className={cn('truncate', state.isPlaceholder && 'text-muted-foreground')}
          data-testid={valueTestId}
        >
          {state.displayLabel}
        </span>
      </SelectTrigger>
      <SelectContent>
        {allowNone ? <SelectItem value={NONE_VALUE}>{noneLabel}</SelectItem> : null}
        {state.isOrphan ? (
          <SelectItem value={state.normalizedValue}>{state.unavailableText}</SelectItem>
        ) : null}
        {state.loadingEmpty ? (
          <SelectItem value={LOADING_VALUE} disabled>
            Loading projects…
          </SelectItem>
        ) : state.list.length === 0 ? (
          <SelectItem value={EMPTY_VALUE} disabled>
            No projects available
          </SelectItem>
        ) : (
          state.list.map((project) => (
            <SelectItem key={project.project_id} value={project.project_id}>
              {project.name}
            </SelectItem>
          ))
        )}
      </SelectContent>
    </Select>
  );
}
