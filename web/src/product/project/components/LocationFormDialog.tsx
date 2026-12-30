import {
  Dialog,
  DialogBody,
  DialogContent,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog';
import { Button } from '@/components/ui/button';
import { Checkbox } from '@/components/ui/checkbox';
import { Input } from '@/components/ui/input';
import { Label } from '@/components/ui/label';
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
} from '@/components/ui/select';
import { OperationError } from '@/components/ui/operation-surface';
import { agentDisplayName } from '@/shared/lib/format';
import { cn } from '@/shared/lib/utils';
import { chromeSansRole } from '@/shared/typography/chromeRoles';
import type { Agent } from '@/types';
import type { ProjectLocation } from '@/product/project/types';
import type {
  LocationCheckoutMode,
  RootProtection,
} from '@/product/project/model/locationHelpers';
import { useLocationForm } from '@/product/project/hooks/useLocationForm';

type LocationFormState = ReturnType<typeof useLocationForm>;

export interface LocationFormDialogProps {
  isOpen: boolean;
  projectId: string;
  agents: Agent[];
  editing?: ProjectLocation | null;
  onSaved: (location: ProjectLocation) => void;
  onClose: () => void;
}

function ExistingLocationFields({ form }: { form: LocationFormState }) {
  return (
    <>
      <div className="flex flex-col gap-[var(--nession-shell-space-2)]">
        <Label htmlFor="location-path">Host directory path</Label>
        <Input
          id="location-path"
          data-testid="location-form-path"
          value={form.existingPath}
          onChange={(event) => form.setExistingPath(event.target.value)}
          placeholder="/Users/you/code/project"
          disabled={form.busy}
        />
      </div>
      <div className="grid grid-cols-1 gap-[var(--nession-shell-space-4)] sm:grid-cols-2">
        <div className="flex flex-col gap-[var(--nession-shell-space-2)]">
          <Label htmlFor="location-default-mode">Default checkout mode</Label>
          <Select
            value={form.defaultMode}
            onValueChange={(value) => value && form.setDefaultMode(value as LocationCheckoutMode)}
            disabled={form.busy}
          >
            <SelectTrigger id="location-default-mode" className="w-full">
              <span>{form.defaultMode === 'worktree' ? 'Worktree' : 'Direct'}</span>
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="direct">Direct</SelectItem>
              <SelectItem value="worktree">Worktree</SelectItem>
            </SelectContent>
          </Select>
        </div>
        <div className="flex flex-col gap-[var(--nession-shell-space-2)]">
          <Label htmlFor="location-root-protection">Root protection</Label>
          <Select
            value={form.rootProtection}
            onValueChange={(value) => value && form.setRootProtection(value as RootProtection)}
            disabled={form.busy}
          >
            <SelectTrigger
              id="location-root-protection"
              className="w-full"
              data-testid="location-form-root-protection"
            >
              <span>
                {form.rootProtection === 'forbid_direct'
                  ? 'Forbid direct'
                  : form.rootProtection === 'warn'
                    ? 'Warn on direct'
                    : 'Allow direct'}
              </span>
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="none">Allow direct</SelectItem>
              <SelectItem value="warn">Warn on direct</SelectItem>
              <SelectItem value="forbid_direct">Forbid direct</SelectItem>
            </SelectContent>
          </Select>
        </div>
      </div>
      <div className="grid grid-cols-1 gap-[var(--nession-shell-space-4)] sm:grid-cols-2">
        <div className="flex flex-col gap-[var(--nession-shell-space-2)]">
          <Label htmlFor="location-wt-base">Worktree base dir (optional)</Label>
          <Input
            id="location-wt-base"
            data-testid="location-form-wt-base"
            value={form.worktreeBaseDir}
            onChange={(event) => form.setWorktreeBaseDir(event.target.value)}
            placeholder="~/.nession/worktrees"
            disabled={form.busy}
          />
        </div>
        <div className="flex flex-col gap-[var(--nession-shell-space-2)]">
          <Label htmlFor="location-base-ref">Default base ref (optional)</Label>
          <Input
            id="location-base-ref"
            data-testid="location-form-base-ref"
            value={form.defaultBaseRef}
            onChange={(event) => form.setDefaultBaseRef(event.target.value)}
            placeholder="origin/main"
            disabled={form.busy}
          />
        </div>
      </div>
      <label className="flex items-center gap-[var(--nession-shell-space-2)]">
        <Checkbox
          checked={form.fetchBeforeWorktree}
          onCheckedChange={(checked) => form.setFetchBeforeWorktree(Boolean(checked))}
          disabled={form.busy}
          data-testid="location-form-fetch-before"
        />
        <span className={chromeSansRole('secondary')}>
          Fetch remote before creating a worktree (fail-closed)
        </span>
      </label>
    </>
  );
}

function ManagedLocationFields({
  form,
  editing,
}: {
  form: LocationFormState;
  editing: boolean;
}) {
  return (
    <>
      <div className="flex flex-col gap-[var(--nession-shell-space-2)]">
        <Label htmlFor="location-workspace-id">Workspace ID</Label>
        <Input
          id="location-workspace-id"
          data-testid="location-form-workspace-id"
          value={form.workspaceId}
          onChange={(event) => form.setWorkspaceId(event.target.value)}
          placeholder="ws_00000000-0000-4000-8000-000000000001"
          disabled={form.busy || editing}
        />
      </div>
      <div className="flex flex-col gap-[var(--nession-shell-space-2)]">
        <Label htmlFor="location-base-digest">Base digest (optional)</Label>
        <Input
          id="location-base-digest"
          data-testid="location-form-base-digest"
          value={form.baseDigest}
          onChange={(event) => form.setBaseDigest(event.target.value)}
          placeholder="sha256:..."
          disabled={form.busy}
        />
      </div>
    </>
  );
}

function LocationKindToggle({ form, editing }: { form: LocationFormState; editing: boolean }) {
  return (
    <div className="flex flex-col gap-[var(--nession-shell-space-2)]">
      <Label>Kind</Label>
      <div
        className="grid grid-cols-2 gap-[var(--nession-shell-space-2)]"
        role="radiogroup"
        aria-label="Location kind"
      >
        <Button
          type="button"
          variant={form.kindType === 'existing' ? 'default' : 'outline'}
          data-testid="location-kind-existing"
          disabled={form.busy || editing}
          onClick={() => form.setKindType('existing')}
        >
          Existing
        </Button>
        <Button
          type="button"
          variant={form.kindType === 'managed' ? 'default' : 'outline'}
          data-testid="location-kind-managed"
          disabled={form.busy || editing}
          onClick={() => form.setKindType('managed')}
        >
          Managed
        </Button>
      </div>
      <p className={cn('text-muted-foreground', chromeSansRole('caption'))}>
        {form.kindType === 'existing'
          ? 'User-owned host directory. Deleting this Location never deletes host bytes or worktrees.'
          : 'Agent-owned persistent/EROFS Workspace. Host cache paths are never exposed.'}
      </p>
    </div>
  );
}

/**
 * Create or edit a unified `ProjectLocation` (`Existing` or `Managed`, #5787).
 *
 * `Managed` intentionally omits any host path field: host cache directories
 * remain strictly Agent-internal.
 */
export function LocationFormDialog({
  isOpen,
  projectId,
  agents,
  editing,
  onSaved,
  onClose,
}: LocationFormDialogProps) {
  const form = useLocationForm({ isOpen, projectId, agents, editing, onSaved, onClose });
  const selectedAgent = agents.find((candidate) => candidate.agent_id === form.agentId);

  return (
    <Dialog open={isOpen} onOpenChange={(open) => !open && onClose()}>
      <DialogContent size="standard" data-testid="location-form-dialog">
        <DialogHeader>
          <DialogTitle>{editing ? 'Edit Location' : 'Add Location'}</DialogTitle>
        </DialogHeader>
        <form
          className="flex min-h-0 flex-1 flex-col"
          onSubmit={(event) => {
            event.preventDefault();
            void form.submit();
          }}
        >
          <DialogBody className="flex flex-col gap-[var(--nession-shell-space-4)]">
            <LocationKindToggle form={form} editing={Boolean(editing)} />
            <div className="flex flex-col gap-[var(--nession-shell-space-2)]">
              <Label htmlFor="location-name">Name (optional)</Label>
              <Input
                id="location-name"
                data-testid="location-form-name"
                value={form.name}
                onChange={(event) => form.setName(event.target.value)}
                placeholder={form.kindType === 'existing' ? 'main-repo' : 'managed-workspace'}
                disabled={form.busy}
              />
            </div>
            <div className="flex flex-col gap-[var(--nession-shell-space-2)]">
              <Label htmlFor="location-agent">Agent</Label>
              <Select
                value={form.agentId}
                onValueChange={(value) => value && form.setAgentId(value)}
                disabled={form.busy || Boolean(editing)}
              >
                <SelectTrigger id="location-agent" className="w-full" data-testid="location-form-agent">
                  <span className="truncate">
                    {selectedAgent ? agentDisplayName(selectedAgent) : form.agentId || 'Select an Agent'}
                  </span>
                </SelectTrigger>
                <SelectContent width="content">
                  {agents.map((agent) => (
                    <SelectItem key={agent.agent_id} value={agent.agent_id}>
                      {agentDisplayName(agent)}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </div>
            {form.kindType === 'existing' ? (
              <ExistingLocationFields form={form} />
            ) : (
              <ManagedLocationFields form={form} editing={Boolean(editing)} />
            )}
            <label className="flex items-center gap-[var(--nession-shell-space-2)]">
              <Checkbox
                checked={form.isDefault}
                onCheckedChange={(checked) => form.setIsDefault(Boolean(checked))}
                disabled={form.busy}
                data-testid="location-form-default"
              />
              <span className={chromeSansRole('secondary')}>
                Set as default Location for this Project
              </span>
            </label>
            {form.error ? (
              <OperationError testId="location-form-error">{form.error}</OperationError>
            ) : null}
          </DialogBody>
          <DialogFooter>
            <Button type="button" variant="outline" onClick={onClose} disabled={form.busy}>
              Cancel
            </Button>
            <Button type="submit" disabled={form.busy} data-testid="location-form-submit">
              {form.busy ? 'Saving…' : editing ? 'Save Location' : 'Add Location'}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}
