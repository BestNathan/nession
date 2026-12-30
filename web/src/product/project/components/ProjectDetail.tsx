import { useState } from 'react';
import { GitBranch, HardDrive, MapPin, Plus, Settings } from 'lucide-react';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import {
  DetailEmpty,
  DetailFact,
  DetailFacts,
  DetailGroup,
  DetailHeader,
  DetailNote,
  DetailSection,
  DetailSurface,
} from '@/components/ui/resource-detail';
import { detailInteractiveRowClass } from '@/components/ui/resource-detailStyles';
import { useEnvironmentProfiles } from '@/capabilities/env';
import { cn } from '@/shared/lib/utils';
import { chromeMonoRole, chromeSansRole } from '@/shared/typography/chromeRoles';
import { agentDisplayName } from '@/shared/lib/format';
import {
  isManagedLocation,
  locationAgentId,
  locationExistingPath,
  rootProtectionLabel,
} from '@/product/project/model/locationHelpers';
import type { Agent, Session } from '@/types';
import type { Project, ProjectLocation } from '@/product/project/types';
import { useProjectLocations } from '@/product/project/hooks/useProjectLocations';
import { LocationDetail } from './LocationDetail';
import { LocationFormDialog } from './LocationFormDialog';

export interface ProjectDetailProps {
  project: Project;
  agents: Agent[];
  onCreateSession: (project: Project) => void;
  onSettings: (project: Project) => void;
  /** Related Sessions are a Workspace-content projection, not navigation (#3082). */
  sessions?: Session[];
  onOpenSession?: (session: Session) => void;
  onLocationsChanged?: () => Promise<void> | void;
  /**
   * `heading` is a surface that names itself (Web destination). `context`
   * omits the repeated identity when the host's one App page header already
   * names the Project (#1051, #3137 SC-03).
   */
  identity?: 'heading' | 'context';
}

function LocationRow({
  agents,
  location,
  onSelect,
}: {
  agents: Agent[];
  location: ProjectLocation;
  onSelect: (location: ProjectLocation) => void;
}) {
  const agentId = locationAgentId(location);
  const agent = agents.find((candidate) => candidate.agent_id === agentId);
  const online = agent?.status === 'online';
  const managed = isManagedLocation(location);
  const existingPath = locationExistingPath(location);
  const Icon = managed ? HardDrive : MapPin;

  return (
    <button
      type="button"
      data-testid="project-location-row"
      data-recipe-part="detail-row-button"
      onClick={() => onSelect(location)}
      className={cn(detailInteractiveRowClass, 'w-full gap-[var(--nession-shell-space-2)] text-left')}
    >
      <Icon className="size-[var(--nession-shell-space-4)] shrink-0 text-muted-foreground" aria-hidden />
      <div className="flex min-w-0 flex-1 flex-col gap-[var(--nession-rhythm-field-stack)]">
        <div className="flex flex-wrap items-center gap-[var(--nession-rhythm-fact-stack)]">
          <span className={chromeSansRole('primary')}>
            {location.name || (agent ? agentDisplayName(agent) : agentId)}
          </span>
          <Badge variant={managed ? 'secondary' : 'outline'}>
            {managed ? 'Managed' : 'Existing'}
          </Badge>
          {location.is_default ? <Badge variant="default">Default</Badge> : null}
          {!managed && location.checkout_policy.root_protection !== 'none' ? (
            <Badge variant="outline">
              {rootProtectionLabel(location.checkout_policy.root_protection)}
            </Badge>
          ) : null}
        </div>
        <span className={cn('break-all text-muted-foreground', chromeMonoRole('metadata'))}>
          {existingPath
            ? `${agent ? agentDisplayName(agent) : agentId} · ${existingPath}`
            : location.kind.type === 'managed'
              ? `${agent ? agentDisplayName(agent) : agentId} · ${location.kind.workspace_id}`
              : agentId}
        </span>
      </div>
      <span
        data-testid="project-location-status"
        className={cn(
          chromeSansRole('caption'),
          online ? 'text-agent-online' : 'text-agent-offline',
        )}
      >
        {online ? 'Online' : 'Offline'}
      </span>
    </button>
  );
}

function ProjectHeader({
  project,
  identity,
  onCreateSession,
  onSettings,
}: {
  project: Project;
  identity: 'heading' | 'context';
  onCreateSession: (project: Project) => void;
  onSettings: (project: Project) => void;
}) {
  const heading = identity === 'heading';
  return (
    <DetailHeader
      eyebrow={heading ? 'Project' : undefined}
      title={heading ? project.name : undefined}
      titleTestId={heading ? 'project-detail-title' : undefined}
      level={heading ? 'h1' : 'h2'}
      description={project.description}
      actions={
        <Button
          type="button"
          variant="ghost"
          size="icon"
          data-testid="project-detail-settings"
          aria-label="Project settings"
          title="Project settings"
          onClick={() => onSettings(project)}
        >
          <Settings className="size-[var(--nession-shell-space-4)]" aria-hidden />
        </Button>
      }
    >
      <Button
        type="button"
        data-testid="project-detail-create-session"
        onClick={() => onCreateSession(project)}
      >
        <Plus className="size-[var(--nession-shell-space-4)]" aria-hidden />
        New Session
      </Button>
      <span className={cn('text-muted-foreground', chromeSansRole('caption'))}>
        Project is a declaration; the Session owns its runtime and environment. New Session
        offers an Existing Location or a Managed EROFS composition.
      </span>
    </DetailHeader>
  );
}

function SourceSection({ project }: { project: Project }) {
  return (
    <DetailSection title="Git source">
      {project.source ? (
        <DetailFacts className="gap-[var(--nession-rhythm-fact-stack)]">
          <DetailFact
            label="Repository"
            mono
            valueTestId="project-source-repository"
          >
            <span className="flex items-start gap-[var(--nession-shell-space-2)]">
              <GitBranch className="mt-[var(--nession-rhythm-field-stack)] size-[var(--nession-shell-space-4)] shrink-0 text-muted-foreground" aria-hidden />
              <span>{project.source.repository_url}</span>
            </span>
          </DetailFact>
          <DetailFact label="Ref" mono inline>
            <span data-testid="project-source-ref">{project.source.ref}</span>
          </DetailFact>
        </DetailFacts>
      ) : (
        <DetailEmpty>No Git source configured.</DetailEmpty>
      )}
    </DetailSection>
  );
}

function LocationsSection({
  locations,
  agents,
  onSelectLocation,
  onAddLocation,
}: {
  locations: ProjectLocation[];
  agents: Agent[];
  onSelectLocation: (location: ProjectLocation) => void;
  onAddLocation: () => void;
}) {
  return (
    <DetailSection
      title="Locations"
      action={
        <Button
          type="button"
          variant="ghost"
          size="sm"
          data-testid="project-location-add-btn"
          onClick={onAddLocation}
        >
          <Plus className="size-[var(--nession-shell-space-4)]" aria-hidden />
          Add Location
        </Button>
      }
    >
      {locations.length > 0 ? (
        <DetailGroup>
          {locations.map((location) => (
            <LocationRow
              key={location.location_id}
              agents={agents}
              location={location}
              onSelect={onSelectLocation}
            />
          ))}
        </DetailGroup>
      ) : (
        <DetailEmpty>
          No Locations configured. Add an Existing directory or Managed Workspace before
          creating a Project Session.
        </DetailEmpty>
      )}
    </DetailSection>
  );
}

/**
 * The Project's declared ENV references (#3649), in declaration order.
 *
 * Names are shown; contents never are. A reference absent from the current
 * ENV Library is marked at the fact, because a create that inherits it must
 * fail visibly rather than silently start with a different environment.
 */
function EnvDefaultsFact({ ids }: { ids: string[] }) {
  const { profiles, loading, error } = useEnvironmentProfiles();
  const canCheck = !loading && !error;
  const missing = new Set(
    canCheck
      ? ids.filter(
          (id) =>
            !profiles.some(
              (profile) => profile.source === 'server' && profile.name === id,
            ),
        )
      : [],
  );

  return (
    <DetailFact label="Env profiles" mono inline>
      <span data-testid="project-env-defaults">
        {ids.length === 0
          ? 'None'
          : ids.map((id, index) => (
              <span key={`${id}-${index}`}>
                {index > 0 ? ', ' : ''}
                <span data-testid={`project-env-default-${index}`}>{id}</span>
                {missing.has(id) ? (
                  <span
                    data-testid={`project-env-default-missing-${index}`}
                    className="text-destructive"
                  >
                    {' '}
                    (missing)
                  </span>
                ) : null}
              </span>
            ))}
      </span>
    </DetailFact>
  );
}

function DefaultsSection({ project }: { project: Project }) {
  const defaults = project.session_defaults;
  return (
    <DetailSection title="Session defaults">
      {defaults ? (
        <>
          <DetailFacts className="gap-[var(--nession-shell-space-1)]">
            <DetailFact label="Shell" mono inline>
              {defaults.shell ?? 'Unset'}
            </DetailFact>
            <EnvDefaultsFact ids={defaults.env_profile_ids} />
            <DetailFact label="Sandbox policy" mono inline>
              {defaults.sandbox_policy_ref ?? 'Unset'}
            </DetailFact>
          </DetailFacts>
          <DetailNote>
            Desired defaults only. Session creation owns the realized environment.
          </DetailNote>
        </>
      ) : (
        <DetailEmpty>No Session defaults.</DetailEmpty>
      )}
    </DetailSection>
  );
}

function RelatedSessionsSection({
  sessions,
  onOpenSession,
}: {
  sessions: Session[];
  onOpenSession?: (session: Session) => void;
}) {
  return (
    <DetailSection title="Related Sessions">
      {sessions.length > 0 ? (
        <DetailGroup>
          {sessions.map((session) => (
            <button
              key={session.session_id}
              type="button"
              data-testid="project-related-session"
              data-recipe-part="detail-row-button"
              className={cn(detailInteractiveRowClass, 'justify-between gap-[var(--nession-shell-space-2)]')}
              onClick={() => onOpenSession?.(session)}
            >
              <span className="flex min-w-0 flex-col">
                <span className={cn('truncate', chromeSansRole('primary'))}>
                  {session.session_name}
                </span>
                <span className={cn('truncate text-muted-foreground', chromeSansRole('caption'))}>
                  {session.agent_id}
                </span>
              </span>
              <span className={cn('text-muted-foreground', chromeSansRole('caption'))}>
                Open
              </span>
            </button>
          ))}
        </DetailGroup>
      ) : (
        <DetailEmpty>No other Sessions are associated with this Project.</DetailEmpty>
      )}
    </DetailSection>
  );
}

function ImageSection({ project }: { project: Project }) {
  return (
    <DetailSection title="Image">
      {project.image_digest ? (
        <DetailFact label="Image digest" mono valueTestId="project-image-digest">
          {project.image_digest}
        </DetailFact>
      ) : (
        <DetailEmpty>
          No image digest. Shared EROFS artifacts are referenced by immutable digest
          through the global Image Manager.
        </DetailEmpty>
      )}
    </DetailSection>
  );
}

/** The standalone Project detail body, shared by Web and App (#3025, #5787). */
export function ProjectDetailContent({
  project,
  agents,
  onCreateSession,
  onSettings,
  sessions,
  onOpenSession,
  onLocationsChanged,
  identity = 'heading',
}: ProjectDetailProps) {
  const { locations, upsertLocation, removeLocation } = useProjectLocations(
    project.project_id,
    project.locations,
    onLocationsChanged,
  );
  const [selectedLocationId, setSelectedLocationId] = useState<string | null>(null);
  const [dialogOpen, setDialogOpen] = useState(false);
  const [editingLocation, setEditingLocation] = useState<ProjectLocation | null>(null);

  const selectedLocation = selectedLocationId
    ? locations.find((loc) => loc.location_id === selectedLocationId) ?? null
    : null;

  if (selectedLocation) {
    return (
      <>
        <LocationDetail
          projectId={project.project_id}
          location={selectedLocation}
          agents={agents}
          sessions={sessions ?? []}
          onBack={() => setSelectedLocationId(null)}
          onEdit={(loc) => {
            setEditingLocation(loc);
            setDialogOpen(true);
          }}
          onOpenSession={onOpenSession}
          onChanged={onLocationsChanged}
          onDeleted={() => {
            removeLocation(selectedLocation.location_id);
            setSelectedLocationId(null);
          }}
        />
        <LocationFormDialog
          isOpen={dialogOpen}
          projectId={project.project_id}
          agents={agents}
          editing={editingLocation}
          onSaved={upsertLocation}
          onClose={() => {
            setDialogOpen(false);
            setEditingLocation(null);
          }}
        />
      </>
    );
  }

  return (
    <DetailSurface
      data-testid="project-detail"
      data-project-id={project.project_id}
      className={cn('mx-auto max-w-3xl px-[var(--nession-shell-space-4)] py-[var(--nession-shell-space-4)]')}
    >
      <ProjectHeader
        project={project}
        identity={identity}
        onCreateSession={onCreateSession}
        onSettings={onSettings}
      />
      <SourceSection project={project} />
      <LocationsSection
        locations={locations}
        agents={agents}
        onSelectLocation={(loc) => setSelectedLocationId(loc.location_id)}
        onAddLocation={() => {
          setEditingLocation(null);
          setDialogOpen(true);
        }}
      />
      <DefaultsSection project={project} />
      {sessions === undefined ? null : (
        <RelatedSessionsSection sessions={sessions} onOpenSession={onOpenSession} />
      )}
      <ImageSection project={project} />
      <LocationFormDialog
        isOpen={dialogOpen}
        projectId={project.project_id}
        agents={agents}
        editing={editingLocation}
        onSaved={upsertLocation}
        onClose={() => {
          setDialogOpen(false);
          setEditingLocation(null);
        }}
      />
    </DetailSurface>
  );
}

/** Web: the Project detail is a main-region destination independent of Session. */
export function ProjectDetail(props: ProjectDetailProps) {
  return (
    <div className="flex min-h-0 flex-1 flex-col overflow-y-auto">
      <ProjectDetailContent {...props} />
    </div>
  );
}
