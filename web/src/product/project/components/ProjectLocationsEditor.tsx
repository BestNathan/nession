import { Plus, Trash2 } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { Label } from '@/components/ui/label';
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
} from '@/components/ui/select';
import { ChoiceItemContent } from '@/components/ui/choice-item';
import { FormRow, FormSection } from '@/components/ui/configuration-form';
import { agentDisplayName } from '@/shared/lib/format';
import { chromeSansRole } from '@/shared/typography/chromeRoles';
import { cn } from '@/shared/lib/utils';
import type { Agent } from '@/types';
import type { ProjectDraft, ProjectLocationDraft } from '@/product/project/types';
import { newProjectLocation } from '@/product/project/model/projectDraft';
import type { LocationVerification } from '@/product/project/model/locationVerification';
import { AgentDirectoryPicker } from './AgentDirectoryPicker';

type Location = ProjectDraft['locations'][number];

function AgentField({
  location,
  index,
  agents,
  disabled,
  idPrefix,
  onChange,
}: {
  location: Location;
  index: number;
  agents: Agent[];
  disabled: boolean;
  idPrefix: string;
  onChange: (patch: Partial<Location>) => void;
}) {
  return (
    <div className="flex min-w-0 flex-1 flex-col gap-[var(--nession-shell-space-2)]">
      <Label htmlFor={`${idPrefix}-location-agent-${index}`}>Agent</Label>
      <Select
        value={location.agent_id}
        onValueChange={(value) => value && onChange({ agent_id: value })}
        disabled={disabled}
      >
        <SelectTrigger
          id={`${idPrefix}-location-agent-${index}`}
          size="field"
          className="w-full"
        >
          <span className="truncate">
            {agentDisplayName(
              agents.find((agent) => agent.agent_id === location.agent_id) ?? {
                agent_id: location.agent_id,
                hostname: location.agent_id,
              } as Agent,
            )}
          </span>
        </SelectTrigger>
        <SelectContent width="content">
          {agents.map((agent) => (
            <SelectItem key={agent.agent_id} value={agent.agent_id} anatomy="resource">
              <ChoiceItemContent
                title={agentDisplayName(agent)}
                meta={
                  agent.display_name && agent.display_name !== agent.hostname
                    ? agent.hostname
                    : undefined
                }
                status={
                  agent.status === 'online'
                    ? 'Online'
                    : agent.status === 'offline'
                      ? 'Offline'
                      : 'Degraded'
                }
                statusTone={agent.status === 'online' ? 'neutral' : 'unavailable'}
              />
            </SelectItem>
          ))}
        </SelectContent>
      </Select>
    </div>
  );
}

function RemoveButton({
  index,
  disabled,
  stacked,
  onRemove,
}: {
  index: number;
  disabled: boolean;
  stacked: boolean;
  onRemove: () => void;
}) {
  if (stacked) {
    return (
      <Button
        type="button"
        variant="ghost"
        size="sm"
        aria-label="Remove Existing Location"
        data-testid={`project-location-remove-${index}`}
        onClick={onRemove}
        disabled={disabled}
        className="min-h-[length:var(--nession-control-md)]"
      >
        <Trash2 className="size-[var(--nession-shell-space-4)]" aria-hidden />
        Remove
      </Button>
    );
  }
  return (
    <div className="flex flex-col gap-[var(--nession-shell-space-2)] self-start">
      {/* The action sits in the same label slot as the field labels, so it
          aligns with the control band rather than the bottom of a grown
          Directory field. */}
      <span aria-hidden className="hidden h-[var(--nession-shell-space-3)] sm:block" />
      <Button
        type="button"
        variant="ghost"
        size="icon"
        aria-label="Remove Existing Location"
        data-testid={`project-location-remove-${index}`}
        onClick={onRemove}
        disabled={disabled}
        className="self-start"
      >
        <Trash2 className="size-[var(--nession-shell-space-4)]" aria-hidden />
      </Button>
    </div>
  );
}

function agentLabelFor(agents: Agent[], agentId: string): string {
  const agent = agents.find((candidate) => candidate.agent_id === agentId);
  return agent
    ? agentDisplayName(agent)
    : agentId || 'the selected Agent';
}

function LocationRows({
  locations,
  agents,
  disabled,
  idPrefix,
  stacked,
  verification,
  onChange,
  onVerify,
  onRemove,
}: {
  locations: Location[];
  agents: Agent[];
  disabled: boolean;
  idPrefix: string;
  stacked: boolean;
  verification: Record<string, LocationVerification>;
  onChange: (index: number, patch: Partial<Location>) => void;
  onVerify: (location: ProjectLocationDraft) => void;
  onRemove: (index: number) => void;
}) {
  return (
    <>
      {locations.map((location, index) =>
        stacked ? (
          <FormRow
            key={location.client_id}
            className="gap-[var(--nession-shell-space-3)]"
            data-testid="project-location-editor"
          >
            <div className="flex items-center justify-between">
              <span className={cn('text-muted-foreground', chromeSansRole('caption'))}>
                Location {index + 1}
              </span>
              <RemoveButton
                index={index}
                disabled={disabled}
                stacked
                onRemove={() => onRemove(index)}
              />
            </div>
            <AgentField
              location={location}
              index={index}
              agents={agents}
              disabled={disabled}
              idPrefix={idPrefix}
              onChange={(patch) => onChange(index, patch)}
            />
            <AgentDirectoryPicker
              location={location}
              index={index}
              agentLabel={agentLabelFor(agents, location.agent_id)}
              verification={verification[location.client_id]}
              disabled={disabled}
              idPrefix={idPrefix}
              stacked
              onChange={(patch) => onChange(index, patch)}
              onVerify={onVerify}
            />
          </FormRow>
        ) : (
          <div
            key={location.client_id}
            className="flex flex-col items-stretch gap-[var(--nession-shell-space-2)] sm:flex-row sm:items-start"
            data-testid="project-location-editor"
          >
            <AgentField
              location={location}
              index={index}
              agents={agents}
              disabled={disabled}
              idPrefix={idPrefix}
              onChange={(patch) => onChange(index, patch)}
            />
            <AgentDirectoryPicker
              location={location}
              index={index}
              agentLabel={agentLabelFor(agents, location.agent_id)}
              verification={verification[location.client_id]}
              disabled={disabled}
              idPrefix={idPrefix}
              stacked={false}
              onChange={(patch) => onChange(index, patch)}
              onVerify={onVerify}
            />
            <RemoveButton
              index={index}
              disabled={disabled}
              stacked={false}
              onRemove={() => onRemove(index)}
            />
          </div>
        ),
      )}
    </>
  );
}

/**
 * Existing Locations editor: zero or more `{agent_id, path}` declarations.
 *
 * `layout` names the composition, not the data: Web keeps an Agent/Directory
 * row that reflows to stacked controls when the dialog is constrained; App
 * always stacks, with touch-sized fields and a full-width Remove action
 * (#3089). Agent and Directory are top-aligned peers on the Experience control
 * band; Directory starts compact and grows downward with a wrapped path, so a
 * long value never drags the Agent field or the Remove action down (#3136). The
 * directory is still a textarea rather than a single-line input, because a long
 * path in a single-line control hides its own beginning.
 */
export function ProjectLocationsEditor({
  draft,
  onChange,
  agents,
  disabled,
  idPrefix,
  layout = 'responsive',
  verification,
  onVerifyLocation,
}: {
  draft: ProjectDraft;
  onChange: (next: ProjectDraft) => void;
  agents: Agent[];
  disabled: boolean;
  idPrefix: string;
  layout?: 'responsive' | 'stacked';
  verification: Record<string, LocationVerification>;
  onVerifyLocation: (location: ProjectLocationDraft) => void;
}) {
  const setLocation = (index: number, patch: Partial<Location>) => {
    onChange({
      ...draft,
      locations: draft.locations.map((location, i) =>
        i === index ? { ...location, ...patch } : location,
      ),
    });
  };

  const removeLocation = (index: number) => {
    onChange({
      ...draft,
      locations: draft.locations.filter((_, i) => i !== index),
    });
  };

  const stacked = layout === 'stacked';

  return (
    <FormSection
      title="Existing Locations"
      description="Optional. Agent directories this Project can start Sessions from."
      action={
        <Button
          type="button"
          variant="ghost"
          size="sm"
          data-testid="project-location-add"
          onClick={() =>
            onChange({
              ...draft,
              locations: [
                ...draft.locations,
                newProjectLocation(agents[0]?.agent_id ?? '', ''),
              ],
            })
          }
          disabled={disabled || agents.length === 0}
          className={stacked ? 'min-h-[length:var(--nession-control-md)]' : undefined}
        >
          <Plus className="size-[var(--nession-shell-space-4)]" aria-hidden />
          Add Location
        </Button>
      }
    >
      {agents.length === 0 ? (
        <p className={cn('text-muted-foreground', chromeSansRole('secondary'))}>
          No Agents are known yet. A Project can be created now and gain a location later.
        </p>
      ) : draft.locations.length === 0 ? (
        <p className={cn('text-muted-foreground', chromeSansRole('secondary'))}>
          No Existing Locations. A Project may exist without one.
        </p>
      ) : (
        <LocationRows
          locations={draft.locations}
          agents={agents}
          disabled={disabled}
          idPrefix={idPrefix}
          stacked={stacked}
          verification={verification}
          onChange={setLocation}
          onVerify={onVerifyLocation}
          onRemove={removeLocation}
        />
      )}
    </FormSection>
  );
}
