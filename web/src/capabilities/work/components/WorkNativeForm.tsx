import { useState, type FormEvent } from 'react';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { Label } from '@/components/ui/label';
import { Textarea } from '@/components/ui/textarea';
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from '@/components/ui/select';
import { ProjectSelect } from '@/capabilities/project';
import type { Project } from '@/product/project/types';
import { cn } from '@/shared/lib/utils';
import { chromeSansRole } from '@/shared/typography/chromeRoles';
import type { NativeWorkStatus } from '../WorkPlugin';
import type { WorkNativeDraft } from '../model/types';
import { WORK_CARD_CLASS } from './workStyles';

export interface WorkNativeFormProps {
  mode: 'create' | 'edit';
  initial?: WorkNativeDraft;
  projects?: readonly Project[];
  projectsLoading?: boolean;
  submitting: boolean;
  error: string | null;
  onSubmit: (draft: WorkNativeDraft) => Promise<void>;
  onCancel: () => void;
}

const STATUS_OPTIONS: readonly { value: NativeWorkStatus; label: string }[] = [
  { value: 'open', label: 'Open' },
  { value: 'in_progress', label: 'In progress' },
  { value: 'done', label: 'Done' },
  { value: 'archived', label: 'Archived' },
];

function NativeWorkStatusProjectFields({
  status,
  projectId,
  projects,
  projectsLoading,
  submitting,
  onStatusChange,
  onProjectIdChange,
}: {
  status: NativeWorkStatus;
  projectId: string;
  projects?: readonly Project[];
  projectsLoading?: boolean;
  submitting: boolean;
  onStatusChange: (value: NativeWorkStatus) => void;
  onProjectIdChange: (value: string) => void;
}) {
  return (
    <div className="grid gap-[var(--nession-shell-space-3)] sm:grid-cols-2">
      <div className="flex flex-col gap-[var(--nession-shell-space-1)]">
        <Label htmlFor="work-form-status">Status</Label>
        <Select
          value={status}
          onValueChange={(value) => {
            if (value) {
              onStatusChange(value as NativeWorkStatus);
            }
          }}
          disabled={submitting}
        >
          <SelectTrigger id="work-form-status" data-testid="work-form-status">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {STATUS_OPTIONS.map((option) => (
              <SelectItem key={option.value} value={option.value}>
                {option.label}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      </div>
      <div className="flex flex-col gap-[var(--nession-shell-space-1)]">
        <Label htmlFor="work-form-project">Project (optional)</Label>
        <ProjectSelect
          id="work-form-project"
          testId="work-form-project"
          size="field"
          allowNone
          noneLabel="No Project"
          value={projectId}
          onChange={onProjectIdChange}
          projects={projects}
          loading={projectsLoading}
          disabled={submitting}
        />
      </div>
    </div>
  );
}

export function WorkNativeForm({
  mode,
  initial,
  projects,
  projectsLoading,
  submitting,
  error,
  onSubmit,
  onCancel,
}: WorkNativeFormProps) {
  const [title, setTitle] = useState(initial?.title ?? '');
  const [description, setDescription] = useState(initial?.description ?? '');
  const [status, setStatus] = useState<NativeWorkStatus>(initial?.status ?? 'open');
  const [projectId, setProjectId] = useState(initial?.project_id ?? '');
  const [localError, setLocalError] = useState<string | null>(null);

  const handleSubmit = (event: FormEvent) => {
    event.preventDefault();
    const trimmedTitle = title.trim();
    if (!trimmedTitle) {
      setLocalError('Title is required.');
      return;
    }
    setLocalError(null);
    void onSubmit({
      title: trimmedTitle,
      description: description.trim() || null,
      status,
      project_id: projectId.trim() || null,
    });
  };

  const displayedError = localError ?? error;

  return (
    <form
      data-testid={mode === 'create' ? 'work-create-form' : 'work-edit-form'}
      onSubmit={handleSubmit}
      className={cn(WORK_CARD_CLASS, 'flex flex-col gap-[var(--nession-shell-space-4)]')}
    >
      <div className="flex flex-col gap-[var(--nession-shell-space-1)]">
        <h2 className={cn('text-foreground', chromeSansRole('title'))}>
          {mode === 'create' ? 'New Native Work' : 'Edit Native Work'}
        </h2>
        <p className={cn('text-muted-foreground', chromeSansRole('metadata'))}>
          Stored internally in Nession (native_works). External issues remain read-only references.
        </p>
      </div>

      <div className="flex flex-col gap-[var(--nession-shell-space-1)]">
        <Label htmlFor="work-form-title">Title</Label>
        <Input
          id="work-form-title"
          data-testid="work-form-title"
          value={title}
          onChange={(event) => setTitle(event.target.value)}
          placeholder="Short, actionable title"
          maxLength={200}
          disabled={submitting}
          required
        />
      </div>

      <div className="flex flex-col gap-[var(--nession-shell-space-1)]">
        <Label htmlFor="work-form-description">Description</Label>
        <Textarea
          id="work-form-description"
          data-testid="work-form-description"
          value={description}
          onChange={(event) => setDescription(event.target.value)}
          placeholder="Context, goals, or notes"
          rows={5}
          disabled={submitting}
        />
      </div>

      <NativeWorkStatusProjectFields
        status={status}
        projectId={projectId}
        projects={projects}
        projectsLoading={projectsLoading}
        submitting={submitting}
        onStatusChange={setStatus}
        onProjectIdChange={setProjectId}
      />

      {displayedError ? (
        <p role="alert" className={cn('text-destructive', chromeSansRole('caption'))}>
          {displayedError}
        </p>
      ) : null}

      <div className="flex items-center justify-end gap-[var(--nession-shell-space-2)]">
        <Button type="button" variant="outline" size="sm" disabled={submitting} onClick={() => onCancel()}>
          Cancel
        </Button>
        <Button type="submit" size="sm" disabled={submitting} data-testid="work-form-submit">
          {submitting ? 'Saving…' : mode === 'create' ? 'Create Work' : 'Save changes'}
        </Button>
      </div>
    </form>
  );
}
