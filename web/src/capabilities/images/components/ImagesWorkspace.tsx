import { useState } from 'react';
import {
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  Download,
  HardDrive,
  RefreshCw,
} from 'lucide-react';
import { ImagePullDialog } from './ImagePullDialog';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import {
  FormActions,
  FormField,
  FormGrid,
  FormRow,
  FormSection,
  FormSurface,
} from '@/components/ui/configuration-form';
import {
  DetailEmpty,
  DetailFact,
  DetailFacts,
  DetailHeader,
  DetailSection,
  DetailSurface,
} from '@/components/ui/resource-detail';
import { Input } from '@/components/ui/input';
import {
  OperationActions,
  OperationError,
  OperationLead,
} from '@/components/ui/operation-surface';
import { ToggleGroup, ToggleGroupItem } from '@/components/ui/toggle-group';
import { WorkspaceBoundedScrollport } from '@/components/ui/workspace-scrollport';
import type { ImageComposeRepresentation } from '@/generated/protocol/core/server-image-build-submit/v1';
import type { WorkspaceViewProps } from '@/app/workspace/workspaceContext';
import { chromeMonoRole, chromeSansRole } from '@/shared/typography/chromeRoles';
import { cn } from '@/shared/lib/utils';
import {
  imagesApi,
  type ImageBuildDescriptor,
  type ImageDescriptor,
  type ImageLibraryEntry,
  type ImageReferenceImpact,
} from '../ImagesPlugin';
import {
  BUILD_SOURCE_KINDS,
  BUILD_SOURCE_LABEL,
  emptyBuildSourceDraft,
  emptyComposeSourceDraft,
  normalizeBuildAlias,
  validateBuildSource,
  type BuildSourceDraft,
  type BuildSourceErrors,
  type BuildSourceKind,
  type ComposeSourceDraft,
} from '../buildSource';
import {
  IMAGE_BUILD_SOURCES,
  IMAGE_BUILD_STATUSES,
  IMAGE_PAGE_SIZE,
  composeRepresentationLabel,
  imageAliases,
  imageBuildAttemptLabel,
  imageBuildProgressLabel,
  imageBuildSourceKindLabel,
  imageBuildStageLabel,
  imageBuildStatusLabel,
  imageBuildStatusText,
  imageServerStatusLabel,
  imageSourceLabel,
  impactSummary,
  isTerminalBuild,
  libraryManifestDigest,
  libraryRepository,
  libraryTagsLabel,
  libraryTitle,
  representationLabel,
  shortDigest,
  sourceLabel,
} from '../model';
import { useImageBuilds, type ImageBuildsState } from '../hooks/useImageBuilds';
import {
  useImageLibraryPage,
  type ImageLibraryPageState,
} from '../hooks/useImageLibraryPage';
import {
  tagOperationTitle,
  useTagOperation,
  type TagOperationState,
} from '../hooks/useTagOperation';

function ImageStatusBadge({ image }: { image: ImageDescriptor }) {
  const variant =
    image.status === 'ready' ? 'secondary' : image.status === 'failed' ? 'destructive' : 'outline';
  return (
    <Badge variant={variant} data-testid="image-server-status">
      {imageServerStatusLabel(image.status)}
    </Badge>
  );
}

function ImageRow({
  entry,
  expanded,
  onToggle,
}: {
  entry: ImageLibraryEntry;
  expanded: boolean;
  onToggle: () => void;
}) {
  const image = entry.image;
  return (
    <button
      type="button"
      data-testid="image-row"
      data-image-digest={image.digest ?? ''}
      data-image-repository={entry.repository}
      aria-expanded={expanded}
      aria-controls={`image-detail-${image.image_id}`}
      onClick={onToggle}
      className={cn(
        'flex w-full min-w-0 items-center gap-[var(--nession-shell-space-2)] rounded-[var(--nession-radius-control)] border border-transparent px-[var(--nession-shell-space-3)] py-[var(--nession-shell-space-2)] text-left transition-colors',
        'hover:bg-muted focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring',
        expanded && 'bg-muted',
      )}
    >
      <span className="flex min-w-0 flex-1 flex-col gap-[var(--nession-shell-space-1)]">
        <span className="flex min-w-0 items-center justify-between gap-[var(--nession-shell-space-2)]">
          <span className={cn('min-w-0 truncate', chromeSansRole('primary'))}>
            {libraryTitle(entry)}
          </span>
          <ImageStatusBadge image={image} />
        </span>
        <span
          className="min-w-0 truncate text-muted-foreground"
          data-testid="image-row-repository"
        >
          {libraryRepository(entry)}
          {entry.tags.length > 0 ? ` · ${entry.tags.join(', ')}` : ' · No tag'}
          {` · ${representationLabel(entry.representation)}`}
          {` · ${image.size_bytes.toLocaleString()} bytes`}
        </span>
        <span className={cn('min-w-0 truncate text-muted-foreground', chromeMonoRole('code'))}>
          {shortDigest(entry.manifest_digest ?? image.digest)}
        </span>
      </span>
      {expanded ? (
        <ChevronDown aria-hidden="true" className="size-[var(--nession-shell-space-4)] shrink-0 text-muted-foreground" />
      ) : (
        <ChevronRight aria-hidden="true" className="size-[var(--nession-shell-space-4)] shrink-0 text-muted-foreground" />
      )}
    </button>
  );
}

interface TagOperationFieldsProps {
  operation: TagOperationState;
  tagName: string;
  onTagName: (value: string) => void;
  targetDigest: string;
  onTargetDigest: (value: string) => void;
  impact: ImageReferenceImpact | null;
  impactLoading: boolean;
  acceptImpact: boolean;
  onAcceptImpact: (value: boolean) => void;
  needsReview: boolean;
}

function TagOperationFields(props: TagOperationFieldsProps) {
  const { operation, impact, impactLoading, needsReview } = props;
  return (
    <>
      <OperationLead>
        {operation.kind === 'remove'
          ? 'Unlinking a Tag changes only this mutable reference. Durable pins, other Tags, CAS bytes, running consumers and Agent cache are untouched; Server GC remains the only reclaim authority.'
          : 'A Tag is a mutable, repository-scoped reference. The immutable Manifest digest and every pinned Session or Project revision stay unchanged.'}
      </OperationLead>
      {operation.kind === 'remove' ? (
        <DetailFacts>
          <DetailFact label="Tag" mono>
            {operation.tag}
          </DetailFact>
          <DetailFact label="Expected digest" mono>
            {operation.expected ?? 'Unknown'}
          </DetailFact>
          <DetailFact label="Reference impact" testId="images-tag-impact">
            {impactLoading ? 'Reading the Server reference graph…' : impactSummary(impact)}
          </DetailFact>
        </DetailFacts>
      ) : (
        <div className="flex min-w-0 flex-wrap items-center gap-[var(--nession-shell-space-1)]">
          <Input
            type="text"
            value={props.tagName}
            placeholder="tag name"
            aria-label="Tag name"
            data-testid="images-tag-name"
            className="min-w-0 flex-1"
            disabled={operation.kind === 'move'}
            onChange={(event) => props.onTagName(event.target.value)}
          />
          <Input
            type="text"
            value={props.targetDigest}
            placeholder="sha256:<64 hex> target"
            aria-label="Target manifest digest"
            data-testid="images-tag-target"
            className="min-w-0 flex-1"
            onChange={(event) => props.onTargetDigest(event.target.value)}
          />
        </div>
      )}
      {operation.kind === 'remove' && needsReview && impact !== null && !impact.unknown ? (
        <label
          className="flex min-w-0 items-center gap-[var(--nession-shell-space-2)]"
          data-testid="images-tag-impact-confirm-label"
        >
          <input
            type="checkbox"
            checked={props.acceptImpact}
            data-testid="images-tag-impact-confirm"
            onChange={(event) => props.onAcceptImpact(event.target.checked)}
          />
          <span className={cn('text-muted-foreground', chromeSansRole('secondary'))}>
            I reviewed the reference impact; unlink the Tag only.
          </span>
        </label>
      ) : null}
    </>
  );
}

function TagOperationFeedback({
  conflictDigest,
  error,
}: {
  conflictDigest: string | null;
  error: string | null;
}) {
  return (
    <>
      {conflictDigest ? (
        <p className="break-all text-destructive" data-testid="images-tag-conflict">
          The Tag now resolves to {conflictDigest}. Refresh and review the operation again; the
          expected digest was not bypassed.
        </p>
      ) : null}
      {error ? <OperationError testId="images-tag-error">{error}</OperationError> : null}
    </>
  );
}

/**
 * One deliberate Tag operation (#3799).
 *
 * The Server is the mutation authority. A CAS conflict is surfaced with the
 * digest the Tag actually resolves to and requires a fresh review; a known
 * reference impact needs explicit confirmation, and an unobservable impact
 * disables the unlink entirely.
 */
function TagOperationSection({
  entry,
  operation,
  onClose,
  onChanged,
}: {
  entry: ImageLibraryEntry;
  operation: TagOperationState;
  onClose: () => void;
  onChanged: () => void;
}) {
  const state = useTagOperation(entry, operation, onClose, onChanged);
  return (
    <DetailSection title={tagOperationTitle(operation.kind)} level="h3">
      <div data-testid="images-tag-operation" className="flex min-w-0 flex-col gap-[var(--nession-shell-space-2)]">
        <TagOperationFields
          operation={operation}
          tagName={state.tagName}
          onTagName={state.setTagName}
          targetDigest={state.targetDigest}
          onTargetDigest={state.setTargetDigest}
          impact={state.impact}
          impactLoading={state.impactLoading}
          acceptImpact={state.acceptImpact}
          onAcceptImpact={state.setAcceptImpact}
          needsReview={state.needsReview}
        />
        <TagOperationFeedback
          conflictDigest={state.conflictDigest}
          error={state.error}
        />
        <OperationActions>
          <Button
            type="button"
            size="sm"
            variant="outline"
            data-testid="images-tag-cancel"
            disabled={state.busy}
            onClick={onClose}
          >
            Cancel
          </Button>
          <Button
            type="button"
            size="sm"
            data-testid="images-tag-confirm"
            disabled={state.confirmDisabled}
            onClick={() => void state.submit()}
          >
            {state.busy
              ? 'Applying…'
              : operation.kind === 'remove'
                ? 'Unlink tag'
                : 'Apply tag'}
          </Button>
        </OperationActions>
      </div>
    </DetailSection>
  );
}

function ImagesIdentityFacts({ entry }: { entry: ImageLibraryEntry }) {
  const image = entry.image;
  const aliases = imageAliases(image);
  return (
    <DetailFacts>
      <DetailFact label="Repository" testId="images-detail-repository">
        {libraryRepository(entry)}
      </DetailFact>
      <DetailFact label="Tags" testId="images-detail-tags">
        {libraryTagsLabel(entry)}
      </DetailFact>
      <DetailFact label="Manifest / Index" mono testId="images-detail-manifest">
        {libraryManifestDigest(entry)}
      </DetailFact>
      <DetailFact label="Kind" testId="images-detail-kind">
        {entry.kind ?? 'Unknown kind'}
      </DetailFact>
      <DetailFact label="Media type" mono testId="images-detail-media-type">
        {entry.media_type ?? 'Unknown media type'}
      </DetailFact>
      <DetailFact label="Platform" testId="images-detail-platform">
        {entry.platform ?? 'Unknown platform'}
      </DetailFact>
      <DetailFact label="Representation" testId="images-detail-representation">
        {representationLabel(entry.representation)}
      </DetailFact>
      <DetailFact label="Aliases" testId="images-detail-aliases">
        {aliases.length > 0 ? aliases.join(', ') : 'No alias'}
      </DetailFact>
      <DetailFact label="Source" testId="images-detail-source">
        {sourceLabel(image)}
      </DetailFact>
      {image.source.kind === 'compose' ? (
        <DetailFact label="Compose output" testId="images-detail-compose-representation">
          {composeRepresentationLabel(image.source.representation)}
        </DetailFact>
      ) : null}
      {image.source_sha ? (
        <DetailFact label="Source commit" mono testId="images-detail-source-sha">
          {image.source_sha}
        </DetailFact>
      ) : null}
      <DetailFact label="Size" testId="images-detail-size">
        {image.size_bytes.toLocaleString()} bytes
      </DetailFact>
      <DetailFact label="Created" testId="images-detail-created">
        {new Date(image.created_at * 1000).toLocaleString()}
      </DetailFact>
    </DetailFacts>
  );
}

function ImagesTagsSection({
  entry,
  onTagsChanged,
}: {
  entry: ImageLibraryEntry;
  onTagsChanged: () => void;
}) {
  const [operation, setOperation] = useState<TagOperationState | null>(null);
  const canManageTags = entry.repository !== '' && entry.manifest_digest !== null;
  return (
    <DetailSection title="Tags" level="h3">
      <p className={cn('text-muted-foreground', chromeSansRole('secondary'))}>
        A Tag is a mutable repository-scoped reference. Moving or unlinking it never changes the
        immutable Manifest or a pinned consumer revision.
      </p>
      <div className="flex min-w-0 flex-wrap items-center gap-[var(--nession-shell-space-1)]">
        {entry.tags.map((tag) => (
          <span
            key={tag}
            data-testid="images-tag"
            className="flex items-center gap-[var(--nession-shell-space-1)] rounded-[var(--nession-radius-control)] border border-border px-[var(--nession-shell-space-2)] py-[var(--nession-shell-space-1)]"
          >
            <span className={chromeMonoRole('code')}>{tag}</span>
            <Button
              type="button"
              size="sm"
              variant="ghost"
              data-testid={`images-tag-move-${tag}`}
              disabled={!canManageTags}
              onClick={() =>
                setOperation({ kind: 'move', tag, expected: entry.manifest_digest ?? null })
              }
            >
              Move
            </Button>
            <Button
              type="button"
              size="sm"
              variant="ghost"
              data-testid={`images-tag-remove-${tag}`}
              disabled={!canManageTags}
              onClick={() =>
                setOperation({ kind: 'remove', tag, expected: entry.manifest_digest ?? null })
              }
            >
              Unlink
            </Button>
          </span>
        ))}
        <Button
          type="button"
          size="sm"
          variant="outline"
          data-testid="images-tag-create"
          disabled={!canManageTags}
          onClick={() => setOperation({ kind: 'create', tag: '', expected: null })}
        >
          Create tag
        </Button>
      </div>
      {!canManageTags ? (
        <p
          className={cn('text-muted-foreground', chromeSansRole('secondary'))}
          data-testid="images-tag-unavailable"
        >
          No Server catalog identity is readable for this revision; Tag changes are unavailable.
        </p>
      ) : null}
      {operation ? (
        <TagOperationSection
          entry={entry}
          operation={operation}
          onClose={() => setOperation(null)}
          onChanged={onTagsChanged}
        />
      ) : null}
    </DetailSection>
  );
}

function ImagesDependenciesSection({ entry }: { entry: ImageLibraryEntry }) {
  return (
    <DetailSection title="Dependencies" level="h3">
      <DetailFacts>
        <DetailFact label="Descriptor edges" testId="images-detail-layers">
          {entry.layers.length}
        </DetailFact>
        <DetailFact label="Reachable EROFS blobs" testId="images-detail-closure">
          {entry.closure.length}
        </DetailFact>
      </DetailFacts>
      {entry.layers.length > 0 ? (
        <ul className="flex min-w-0 flex-col gap-[var(--nession-shell-space-1)]">
          {entry.layers.map((layer) => (
            <li
              key={`${layer.role}-${layer.digest}`}
              data-testid="images-detail-layer"
              className="flex min-w-0 items-center gap-[var(--nession-shell-space-2)]"
            >
              <span className={chromeSansRole('caption')}>{layer.role}</span>
              <span className={cn('min-w-0 truncate', chromeMonoRole('code'))}>
                {shortDigest(layer.digest)}
              </span>
            </li>
          ))}
        </ul>
      ) : (
        <p
          className={cn('text-muted-foreground', chromeSansRole('secondary'))}
          data-testid="images-detail-layers-unknown"
        >
          No descriptor closure is readable; representation is unknown.
        </p>
      )}
    </DetailSection>
  );
}

function ImagesReferencesSection({ entry }: { entry: ImageLibraryEntry }) {
  const image = entry.image;
  return (
    <DetailSection title="References and availability" level="h3">
      <DetailFacts>
        <DetailFact label="Reference impact" testId="images-detail-impact">
          {impactSummary(entry.impact)}
        </DetailFact>
        <DetailFact label="Server" testId="images-detail-server">
          {imageServerStatusLabel(image.status)}
        </DetailFact>
        <DetailFact label="Agent cache" testId="images-detail-agent-cache">
          Unknown here; observed only in Distribution for the current Session
        </DetailFact>
        <DetailFact label="Sandbox runtime" testId="images-detail-runtime">
          {entry.representation === 'referenced'
            ? 'Referenced composite: not a Sandbox MountPlan input'
            : 'Checked by the consumer flow at prepare time'}
        </DetailFact>
      </DetailFacts>
    </DetailSection>
  );
}

function ImagesBuildSections({ image }: { image: ImageDescriptor }) {
  return (
    <>
      <DetailSection title="Build state" level="h3">
        {image.status === 'ready' ? (
          <p className={cn('text-muted-foreground', chromeSansRole('secondary'))}>
            Server Ready means the immutable Blob exists. Agent cache readiness is observed
            separately in a Session context and is never implied here.
          </p>
        ) : image.status === 'failed' ? (
          <p className={cn('text-destructive', chromeSansRole('secondary'))}>
            {image.error ?? 'The build failed; no bytes are offered as ready.'}
          </p>
        ) : (
          <p className={cn('text-muted-foreground', chromeSansRole('secondary'))}>
            The build worker is still running. No bytes are offered as ready.
          </p>
        )}
      </DetailSection>
      <DetailSection title="Packaging" level="h3">
        <DetailFacts>
          <DetailFact label="Compression" mono>
            {image.packaging.compression}
          </DetailFact>
          <DetailFact label="Block size" mono>
            {image.packaging.block_size}
          </DetailFact>
          <DetailFact label="Fixed timestamp" mono>
            {image.packaging.fixed_timestamp}
          </DetailFact>
        </DetailFacts>
      </DetailSection>
    </>
  );
}

export function ImagesDetail({
  entry,
  onTagsChanged,
}: {
  entry: ImageLibraryEntry;
  onTagsChanged: () => void;
}) {
  const image = entry.image;
  return (
    <DetailSurface data-testid="images-detail">
      <DetailHeader
        eyebrow="Server-owned immutable image"
        title={libraryTitle(entry)}
        titleTestId="images-detail-title"
        badges={<ImageStatusBadge image={image} />}
        meta={
          <span className={cn('break-all', chromeMonoRole('code'))}>
            {entry.manifest_digest ?? image.digest ?? 'No digest (build not ready)'}
          </span>
        }
        description="The Server owns these bytes, the Manifest identity and the mutable Tags. A Project or Session pins an immutable digest; a Tag move never rebinds it."
      />
      <ImagesIdentityFacts entry={entry} />
      <ImagesTagsSection entry={entry} onTagsChanged={onTagsChanged} />
      <ImagesDependenciesSection entry={entry} />
      <ImagesReferencesSection entry={entry} />
      <ImagesBuildSections image={image} />
    </DetailSurface>
  );
}

function BuildStatusBadge({ build }: { build: ImageBuildDescriptor }) {
  const variant =
    build.status === 'succeeded'
      ? 'secondary'
      : build.status === 'failed'
        ? 'destructive'
        : 'outline';
  return (
    <Badge variant={variant} data-testid="image-build-status">
      {imageBuildStatusLabel(build)}
    </Badge>
  );
}

function ImageBuildDetail({ build }: { build: ImageBuildDescriptor }) {
  return (
    <div
      className="flex min-w-0 flex-col gap-[var(--nession-shell-space-2)] rounded-[var(--nession-radius-surface)] border border-border bg-muted/40 px-[var(--nession-shell-space-3)] py-[var(--nession-shell-space-2)]"
      data-testid="image-build-detail"
    >
      <dl className="grid min-w-0 grid-cols-[max-content_minmax(0,1fr)] gap-x-[var(--nession-shell-space-3)] gap-y-[var(--nession-shell-space-1)]">
        <dt className={chromeSansRole('caption')}>Image id</dt>
        <dd className={cn('min-w-0 break-all', chromeMonoRole('code'))}>{build.image_id}</dd>
        <dt className={chromeSansRole('caption')}>Source adapter</dt>
        <dd data-testid="image-build-detail-source-kind">
          {imageBuildSourceKindLabel(build.source.kind)}
        </dd>
        <dt className={chromeSansRole('caption')}>Source</dt>
        <dd className="min-w-0 break-all" data-testid="image-build-detail-source">
          {imageSourceLabel(build.source)}
        </dd>
        {build.source_sha ? (
          <>
            <dt className={chromeSansRole('caption')}>Source commit</dt>
            <dd className={cn('min-w-0 break-all', chromeMonoRole('code'))} data-testid="image-build-detail-source-sha">
              {build.source_sha}
            </dd>
          </>
        ) : null}
        <dt className={chromeSansRole('caption')}>Attempt</dt>
        <dd data-testid="image-build-detail-attempt">
          {build.attempt} · {imageBuildStatusLabel(build)}
        </dd>
        <dt className={chromeSansRole('caption')}>Submitted</dt>
        <dd>{new Date(build.created_at * 1000).toLocaleString()}</dd>
        <dt className={chromeSansRole('caption')}>Updated</dt>
        <dd>{new Date(build.updated_at * 1000).toLocaleString()}</dd>
        {build.digest ? (
          <>
            <dt className={chromeSansRole('caption')}>Digest</dt>
            <dd className={cn('min-w-0 break-all', chromeMonoRole('code'))}>{build.digest}</dd>
            <dt className={chromeSansRole('caption')}>Size</dt>
            <dd>{build.size_bytes.toLocaleString()} bytes</dd>
            <dt className={chromeSansRole('caption')}>Deduplicated</dt>
            <dd>{build.deduplicated ? 'Reused published bytes' : 'No'}</dd>
          </>
        ) : null}
      </dl>
      <div className="flex min-w-0 flex-col gap-[var(--nession-shell-space-1)]">
        <h4 className={chromeSansRole('secondary')}>Attempt history</h4>
        {(build.attempts ?? []).length === 0 ? (
          <p className="text-muted-foreground" data-testid="image-build-attempts-empty">
            No attempt has finished yet.
          </p>
        ) : (
          <ul className="flex min-w-0 flex-col gap-[var(--nession-shell-space-1)]" data-testid="image-build-attempts">
            {(build.attempts ?? []).map((attempt) => (
              <li
                key={attempt.attempt}
                className="min-w-0 rounded-[var(--nession-radius-control)] border border-border px-[var(--nession-shell-space-2)] py-[var(--nession-shell-space-1)]"
                data-testid="image-build-attempt"
                data-attempt={attempt.attempt}
                data-attempt-status={attempt.status}
              >
                <p className={chromeSansRole('caption')}>{imageBuildAttemptLabel(attempt)}</p>
                {attempt.diagnostic ? (
                  <p
                    className="min-w-0 break-all text-muted-foreground"
                    data-testid="image-build-attempt-diagnostic"
                  >
                    {attempt.diagnostic}
                  </p>
                ) : null}
                {attempt.error ? (
                  <p
                    className="min-w-0 break-all text-destructive"
                    data-testid="image-build-attempt-error"
                  >
                    {attempt.error}
                  </p>
                ) : null}
              </li>
            ))}
          </ul>
        )}
      </div>
    </div>
  );
}

function ImageBuildRow({
  build,
  selected,
  onSelect,
  onCancel,
  onRetry,
}: {
  build: ImageBuildDescriptor;
  selected: boolean;
  onSelect: () => void;
  onCancel: (buildId: string, attempt: number) => void;
  onRetry: (buildId: string, attempt: number) => void;
}) {
  const terminal = isTerminalBuild(build);
  return (
    <div
      data-testid="image-build-row"
      data-build-id={build.build_id}
      data-build-attempt={build.attempt}
      data-build-status={build.status}
      data-build-source={build.source.kind}
      data-selected={selected ? 'true' : undefined}
      className={cn(
        'flex min-w-0 flex-col gap-[var(--nession-shell-space-2)] rounded-[var(--nession-radius-control)] border border-border px-[var(--nession-shell-space-3)] py-[var(--nession-shell-space-2)]',
        selected && 'bg-muted/30',
      )}
    >
      <button
        type="button"
        data-testid="image-build-select"
        aria-expanded={selected}
        onClick={onSelect}
        className="flex min-w-0 flex-col gap-[var(--nession-shell-space-1)] text-left focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
      >
        <span className="flex min-w-0 items-center justify-between gap-[var(--nession-shell-space-2)]">
          <span className={cn('min-w-0 truncate', chromeSansRole('primary'))}>
            {build.alias ?? build.build_id}
          </span>
          <span className="flex shrink-0 items-center gap-[var(--nession-shell-space-1)]">
            <BuildStatusBadge build={build} />
          </span>
        </span>
        <span
          className="min-w-0 truncate text-muted-foreground"
          data-testid="image-build-source"
        >
          {imageSourceLabel(build.source)}
        </span>
        <span
          className="min-w-0 truncate text-muted-foreground"
          data-testid="image-build-current-attempt"
        >
          Attempt {build.attempt} · {imageBuildStageLabel(build)}
        </span>
        <span
          className="min-w-0 truncate text-muted-foreground"
          data-testid="image-build-stage"
        >
          {imageBuildStageLabel(build)}
        </span>
        <span
          className={cn('min-w-0 truncate text-muted-foreground', chromeMonoRole('code'))}
          data-testid="image-build-progress"
        >
          {imageBuildProgressLabel(build)}
        </span>
        {build.diagnostic ? (
          <span
            className="min-w-0 truncate text-muted-foreground"
            data-testid="image-build-diagnostic"
          >
            {build.diagnostic}
          </span>
        ) : null}
        {build.error ? (
          <span className="min-w-0 break-all text-destructive" data-testid="image-build-error">
            {build.error}
          </span>
        ) : null}
        {build.digest ? (
          <span className={cn('min-w-0 truncate text-muted-foreground', chromeMonoRole('code'))}>
            {shortDigest(build.digest)}
          </span>
        ) : null}
      </button>
      <span className="flex items-center gap-[var(--nession-shell-space-1)]">
        {!terminal ? (
          <Button
            type="button"
            size="sm"
            variant="outline"
            data-testid="image-build-cancel"
            onClick={() => onCancel(build.build_id, build.attempt)}
          >
            Cancel attempt {build.attempt}
          </Button>
        ) : null}
        {build.status === 'failed' || build.status === 'canceled' ? (
          <Button
            type="button"
            size="sm"
            variant="outline"
            data-testid="image-build-retry"
            onClick={() => onRetry(build.build_id, build.attempt)}
          >
            Retry attempt {build.attempt}
          </Button>
        ) : null}
      </span>
      {selected ? <ImageBuildDetail build={build} /> : null}
    </div>
  );
}

function SourceKindToggle({
  kind,
  onChoose,
}: {
  kind: BuildSourceKind;
  onChoose: (kind: BuildSourceKind) => void;
}) {
  return (
    <ToggleGroup
      data-testid="image-build-source-kind"
      aria-label="Build source adapter"
      value={[kind]}
      onValueChange={(values) => {
        const next = values[0];
        if (next === 'github' || next === 'local_directory' || next === 'compose') {
          onChoose(next);
        }
      }}
      size="sm"
      className="flex-wrap"
    >
      {BUILD_SOURCE_KINDS.map((candidate) => (
        <ToggleGroupItem
          key={candidate}
          value={candidate}
          data-testid={`image-build-source-${candidate}`}
        >
          {BUILD_SOURCE_LABEL[candidate]}
        </ToggleGroupItem>
      ))}
    </ToggleGroup>
  );
}

function GithubSourceFields({
  draft,
  errors,
  onChange,
}: {
  draft: BuildSourceDraft;
  errors: BuildSourceErrors;
  onChange: (patch: Partial<BuildSourceDraft>) => void;
}) {
  return (
    <FormGrid>
      <FormField
        id="image-build-repository"
        label="Repository"
        error={errors.repository_url}
        errorTestId="image-build-error-repository-url"
      >
        <Input
          id="image-build-repository"
          type="url"
          value={draft.repositoryUrl}
          placeholder="https://github.com/<owner>/<repo>"
          aria-label="Build repository URL"
          aria-invalid={errors.repository_url ? true : undefined}
          data-testid="image-build-repository"
          onChange={(event) => onChange({ repositoryUrl: event.target.value })}
        />
      </FormField>
      <FormField
        id="image-build-ref"
        label="Branch or commit"
        error={errors.ref}
        errorTestId="image-build-error-ref"
      >
        <Input
          id="image-build-ref"
          type="text"
          value={draft.reference}
          placeholder="main or a full commit SHA"
          aria-label="Build source ref"
          aria-invalid={errors.ref ? true : undefined}
          data-testid="image-build-ref"
          onChange={(event) => onChange({ reference: event.target.value })}
        />
      </FormField>
    </FormGrid>
  );
}

function DirectorySourceFields({
  draft,
  errors,
  onChange,
}: {
  draft: BuildSourceDraft;
  errors: BuildSourceErrors;
  onChange: (patch: Partial<BuildSourceDraft>) => void;
}) {
  return (
    <FormField
      id="image-build-path"
      label="Directory"
      description="An absolute path inside the Server operator's authorized image source root."
      error={errors.path}
      errorTestId="image-build-error-path"
    >
      <Input
        id="image-build-path"
        type="text"
        value={draft.path}
        placeholder="/srv/nession/sources/<name>"
        aria-label="Build source directory"
        aria-invalid={errors.path ? true : undefined}
        data-testid="image-build-path"
        onChange={(event) => onChange({ path: event.target.value })}
      />
    </FormField>
  );
}

function ComposeSourceRow({
  row,
  index,
  errors,
  referenced,
  removeDisabled,
  onChange,
  onRemove,
}: {
  row: ComposeSourceDraft;
  index: number;
  errors: BuildSourceErrors;
  referenced: boolean;
  removeDisabled: boolean;
  onChange: (patch: Partial<ComposeSourceDraft>) => void;
  onRemove: () => void;
}) {
  return (
    <FormRow data-testid={`image-build-compose-row-${index}`}>
      <div className="flex items-center justify-between gap-[var(--nession-shell-space-2)]">
        <span className={cn('text-muted-foreground', chromeSansRole('caption'))}>
          Source Image {index + 1}
        </span>
        <Button
          type="button"
          size="sm"
          variant="ghost"
          aria-label={`Remove source Image ${index + 1}`}
          data-testid={`image-build-compose-remove-${index}`}
          disabled={removeDisabled}
          onClick={onRemove}
        >
          Remove
        </Button>
      </div>
      <FormGrid>
        <FormField
          id={`image-build-compose-repository-${index}`}
          label="Repository"
          error={errors[`compose.${index}.repository`]}
          errorTestId={`image-build-error-compose-${index}-repository`}
        >
          <Input
            id={`image-build-compose-repository-${index}`}
            type="text"
            value={row.repository}
            placeholder="catalog repository"
            aria-label={`Compose source ${index + 1} repository`}
            aria-invalid={errors[`compose.${index}.repository`] ? true : undefined}
            data-testid="image-build-compose-repository"
            onChange={(event) => onChange({ repository: event.target.value })}
          />
        </FormField>
        <FormField
          id={`image-build-compose-ref-${index}`}
          label="Tag or digest"
          error={errors[`compose.${index}.ref`]}
          errorTestId={`image-build-error-compose-${index}-ref`}
        >
          <Input
            id={`image-build-compose-ref-${index}`}
            type="text"
            value={row.reference}
            placeholder="tag or sha256:…"
            aria-label={`Compose source ${index + 1} reference`}
            aria-invalid={errors[`compose.${index}.ref`] ? true : undefined}
            data-testid="image-build-compose-ref"
            onChange={(event) => onChange({ reference: event.target.value })}
          />
        </FormField>
      </FormGrid>
      {referenced ? null : (
        <FormField
          id={`image-build-compose-destination-${index}`}
          label="Destination prefix"
          description="Empty or / places the source at the composed root. Prefixes must not overlap."
          error={errors[`compose.${index}.destination`]}
          errorTestId={`image-build-error-compose-${index}-destination`}
        >
          <Input
            id={`image-build-compose-destination-${index}`}
            type="text"
            value={row.destination}
            placeholder="/opt/<name>"
            aria-label={`Compose source ${index + 1} destination`}
            aria-invalid={errors[`compose.${index}.destination`] ? true : undefined}
            data-testid="image-build-compose-destination"
            onChange={(event) => onChange({ destination: event.target.value })}
          />
        </FormField>
      )}
    </FormRow>
  );
}

function ComposeSourceFields({
  draft,
  errors,
  onRepresentation,
  onRow,
  onAdd,
  onRemove,
}: {
  draft: BuildSourceDraft;
  errors: BuildSourceErrors;
  onRepresentation: (representation: ImageComposeRepresentation) => void;
  onRow: (index: number, patch: Partial<ComposeSourceDraft>) => void;
  onAdd: () => void;
  onRemove: (index: number) => void;
}) {
  const referenced = draft.representation === 'referenced';
  return (
    <div className="flex min-w-0 flex-col gap-[var(--nession-shell-space-2)]" data-testid="image-build-compose">
      {draft.sources.map((row, index) => (
        <ComposeSourceRow
          key={index}
          row={row}
          index={index}
          errors={errors}
          referenced={referenced}
          removeDisabled={draft.sources.length === 1}
          onChange={(patch) => onRow(index, patch)}
          onRemove={() => onRemove(index)}
        />
      ))}
      <FormActions>
        <Button
          type="button"
          size="sm"
          variant="outline"
          data-testid="image-build-compose-add"
          onClick={onAdd}
        >
          Add source Image
        </Button>
      </FormActions>
      {errors.compose ? (
        <p className="text-destructive" role="alert" data-testid="image-build-error-compose">
          {errors.compose}
        </p>
      ) : null}
      <FormField
        label="Output"
        error={errors.representation}
        errorTestId="image-build-error-representation"
      >
        <ToggleGroup
          data-testid="image-build-representation"
          aria-label="Compose output representation"
          value={[draft.representation]}
          onValueChange={(values) => {
            const next = values[0];
            if (next === 'flattened' || next === 'referenced') {
              onRepresentation(next);
            }
          }}
          size="sm"
        >
          <ToggleGroupItem
            value="flattened"
            data-testid="image-build-representation-flattened"
          >
            Flattened
          </ToggleGroupItem>
          <ToggleGroupItem
            value="referenced"
            data-testid="image-build-representation-referenced"
          >
            Referenced
          </ToggleGroupItem>
        </ToggleGroup>
      </FormField>
    </div>
  );
}

function BuildSubmitActions({
  alias,
  error,
  submitting,
  onAlias,
  onSubmit,
}: {
  alias: string;
  error: string | undefined;
  submitting: boolean;
  onAlias: (value: string) => void;
  onSubmit: () => void;
}) {
  return (
    <FormActions>
      <FormField
        id="image-build-alias"
        label="Optional alias"
        description="A mutable tag applied only after the bytes are ready."
        error={error}
        errorTestId="image-build-error-alias"
        className="min-w-0 flex-1"
      >
        <Input
          id="image-build-alias"
          type="text"
          value={alias}
          placeholder="optional alias"
          aria-label="Build alias"
          aria-invalid={error ? true : undefined}
          data-testid="image-build-alias"
          onChange={(event) => onAlias(event.target.value)}
        />
      </FormField>
      <Button
        type="button"
        size="sm"
        data-testid="image-build-submit"
        disabled={submitting}
        onClick={onSubmit}
      >
        {submitting ? 'Submitting…' : 'Build image'}
      </Button>
    </FormActions>
  );
}

function BuildSubmitForm({ onSubmitted }: { onSubmitted: () => void }) {
  const [draft, setDraft] = useState<BuildSourceDraft>(emptyBuildSourceDraft);
  const [alias, setAlias] = useState('');
  const [errors, setErrors] = useState<BuildSourceErrors>({});
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const changeDraft = (patch: Partial<BuildSourceDraft>) => {
    setDraft((current) => ({ ...current, ...patch }));
  };

  const chooseKind = (kind: BuildSourceKind) => {
    setErrors({});
    setError(null);
    setDraft((current) => ({ ...current, kind }));
  };

  const chooseRepresentation = (representation: ImageComposeRepresentation) => {
    setErrors({});
    setDraft((current) => ({
      ...current,
      representation,
      // A referenced result keeps every source at the composed root, so a
      // destination typed for a flattened composition would only fail later.
      sources:
        representation === 'referenced'
          ? current.sources.map((row) => ({ ...row, destination: '' }))
          : current.sources,
    }));
  };

  const changeRow = (index: number, patch: Partial<ComposeSourceDraft>) => {
    setDraft((current) => ({
      ...current,
      sources: current.sources.map((row, rowIndex) =>
        rowIndex === index ? { ...row, ...patch } : row,
      ),
    }));
  };

  const addRow = () => {
    setDraft((current) => ({
      ...current,
      sources: [...current.sources, emptyComposeSourceDraft()],
    }));
  };

  const removeRow = (index: number) => {
    setDraft((current) => ({
      ...current,
      sources: current.sources.filter((_, rowIndex) => rowIndex !== index),
    }));
  };

  const submit = async () => {
    const validation = validateBuildSource(draft);
    const normalizedAlias = normalizeBuildAlias(alias);
    const nextErrors: BuildSourceErrors = { ...validation.errors };
    if (normalizedAlias === null) {
      nextErrors.alias =
        'Use a lowercase tag of at most 128 characters starting with a letter or digit';
    }
    setErrors(nextErrors);
    setError(null);
    if (!validation.source || Object.keys(nextErrors).length > 0) {
      // SC-01: an invalid or non-canonical source never becomes a submitted
      // Server job. The draft stays exactly as typed.
      return;
    }
    setSubmitting(true);
    try {
      await imagesApi.submitBuild(validation.source, {
        alias: normalizedAlias ?? undefined,
      });
      setDraft(emptyBuildSourceDraft());
      setAlias('');
      setErrors({});
      onSubmitted();
    } catch (cause: unknown) {
      setError(cause instanceof Error ? cause.message : 'The build could not be submitted');
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <FormSurface data-testid="image-build-form">
      <FormSection
        title="Source"
        description="Only adapters this Server serves are listed. A build snapshots the declared source; it never runs repository scripts."
      >
        <SourceKindToggle kind={draft.kind} onChoose={chooseKind} />
        {draft.kind === 'github' ? (
          <GithubSourceFields draft={draft} errors={errors} onChange={changeDraft} />
        ) : draft.kind === 'local_directory' ? (
          <DirectorySourceFields draft={draft} errors={errors} onChange={changeDraft} />
        ) : (
          <ComposeSourceFields
            draft={draft}
            errors={errors}
            onRepresentation={chooseRepresentation}
            onRow={changeRow}
            onAdd={addRow}
            onRemove={removeRow}
          />
        )}
      </FormSection>
      <BuildSubmitActions
        alias={alias}
        error={errors.alias}
        submitting={submitting}
        onAlias={setAlias}
        onSubmit={() => void submit()}
      />
      {error ? (
        <p className="text-destructive" data-testid="image-build-submit-error">
          {error}
        </p>
      ) : null}
    </FormSurface>
  );
}

function BuildStatusFilter({
  builds,
}: {
  builds: ImageBuildsState;
}) {
  return (
    <div
      className="flex min-w-0 flex-wrap items-center gap-[var(--nession-shell-space-1)]"
      role="group"
      aria-label="Filter build history by lifecycle"
      data-testid="image-builds-status-filter"
    >
      {IMAGE_BUILD_STATUSES.map((status) => {
        const active = builds.statuses.includes(status);
        return (
          <Button
            key={status}
            type="button"
            size="sm"
            variant={active ? 'secondary' : 'outline'}
            aria-pressed={active}
            data-testid={`image-builds-status-${status}`}
            onClick={() => builds.toggleStatus(status)}
          >
            {imageBuildStatusText(status)}
          </Button>
        );
      })}
    </div>
  );
}

function BuildSourceFilter({ builds }: { builds: ImageBuildsState }) {
  return (
    <div
      className="flex min-w-0 flex-wrap items-center gap-[var(--nession-shell-space-1)]"
      role="group"
      aria-label="Filter build history by source adapter"
      data-testid="image-builds-source-filter"
    >
      {IMAGE_BUILD_SOURCES.map((source) => {
        const active = builds.sources.includes(source);
        return (
          <Button
            key={source}
            type="button"
            size="sm"
            variant={active ? 'secondary' : 'outline'}
            aria-pressed={active}
            data-testid={`image-builds-source-${source}`}
            onClick={() => builds.toggleSource(source)}
          >
            {imageBuildSourceKindLabel(source)}
          </Button>
        );
      })}
    </div>
  );
}

function BuildHistoryFilters({ builds }: { builds: ImageBuildsState }) {
  return (
    <div className="flex min-w-0 flex-col gap-[var(--nession-shell-space-1)]">
      <Input
        type="search"
        value={builds.query}
        placeholder="Search build id, image, alias, digest or source"
        aria-label="Search build history"
        data-testid="image-builds-search"
        onChange={(event) => builds.setQuery(event.target.value)}
      />
      <BuildStatusFilter builds={builds} />
      <BuildSourceFilter builds={builds} />
    </div>
  );
}

function BuildHistoryResults({
  builds,
  selectedId,
  retained,
  retainedOnly,
  onSelect,
  onDeselect,
}: {
  builds: ImageBuildsState;
  selectedId: string | null;
  retained: ImageBuildDescriptor | null;
  retainedOnly: boolean;
  onSelect: (build: ImageBuildDescriptor) => void;
  onDeselect: () => void;
}) {
  const filtered =
    builds.query.trim().length > 0
    || builds.statuses.length > 0
    || builds.sources.length > 0;
  const currentSelected =
    builds.builds.find((build) => build.build_id === selectedId)
    ?? (retained?.build_id === selectedId ? retained : null);
  return (
    <>
      {builds.builds.length === 0 ? (
        <p
          className={cn('text-muted-foreground', chromeSansRole('secondary'))}
          data-testid="images-builds-empty"
        >
          {builds.loading
            ? 'Reading durable builds…'
            : filtered
              ? 'No build matches this search or filter.'
              : 'No builds have been submitted.'}
        </p>
      ) : null}
      {retainedOnly && currentSelected ? (
        <div
          className="flex min-w-0 flex-col gap-[var(--nession-shell-space-1)] rounded-[var(--nession-radius-control)] border border-dashed border-border px-[var(--nession-shell-space-3)] py-[var(--nession-shell-space-2)]"
          data-testid="image-build-selection-retained"
        >
          <p className="text-muted-foreground">
            The selected build is not on this page or filter. Its last observed record
            is kept below; the Server history was not claimed empty.
          </p>
          <ImageBuildRow
            build={currentSelected}
            selected
            onSelect={onDeselect}
            onCancel={(buildId, attempt) => void builds.cancel(buildId, attempt)}
            onRetry={(buildId, attempt) => void builds.retry(buildId, attempt)}
          />
        </div>
      ) : null}
      {builds.builds.length > 0 ? (
        <div className="flex max-h-[var(--nession-shell-agents-panel-max-height)] min-w-0 flex-col gap-[var(--nession-shell-space-1)] overflow-auto">
          {builds.builds.map((build) => (
            <ImageBuildRow
              key={build.build_id}
              build={build}
              selected={build.build_id === selectedId}
              onSelect={() => onSelect(build)}
              onCancel={(buildId, attempt) => void builds.cancel(buildId, attempt)}
              onRetry={(buildId, attempt) => void builds.retry(buildId, attempt)}
            />
          ))}
        </div>
      ) : null}
    </>
  );
}

function BuildHistoryPager({ builds }: { builds: ImageBuildsState }) {
  return (
    <div className="flex items-center justify-between gap-[var(--nession-shell-space-2)] border-t border-border pt-[var(--nession-shell-space-1)]">
      <span
        className={cn('text-muted-foreground', chromeSansRole('caption'))}
        data-testid="image-builds-page-label"
      >
        {builds.total === 0
          ? '0 builds'
          : `${builds.offset + 1}–${builds.offset + builds.builds.length} of ${builds.total}`}
      </span>
      <span className="flex items-center gap-[var(--nession-shell-space-1)]">
        <Button
          type="button"
          size="sm"
          variant="outline"
          disabled={!builds.hasPrevious || builds.loading}
          data-testid="image-builds-previous"
          onClick={builds.previous}
        >
          <ChevronLeft aria-hidden="true" /> Previous
        </Button>
        <Button
          type="button"
          size="sm"
          variant="outline"
          disabled={!builds.hasNext || builds.loading}
          data-testid="image-builds-next"
          onClick={builds.next}
        >
          Next <ChevronRight aria-hidden="true" />
        </Button>
      </span>
    </div>
  );
}

export function ImagesBuildsPanel({ builds }: { builds: ImageBuildsState }) {
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [retained, setRetained] = useState<ImageBuildDescriptor | null>(null);
  const retainedOnly =
    selectedId !== null
    && !builds.builds.some((build) => build.build_id === selectedId);
  const select = (build: ImageBuildDescriptor) => {
    setRetained(build);
    setSelectedId((current) => (current === build.build_id ? null : build.build_id));
  };
  return (
    <div
      className="flex min-w-0 flex-col gap-[var(--nession-shell-space-2)] border-b border-border p-[var(--nession-shell-space-3)]"
      data-testid="images-builds"
    >
      <div className="flex min-w-0 items-center justify-between gap-[var(--nession-shell-space-2)]">
        <h3 className={cn('min-w-0', chromeSansRole('title'))}>Build activity</h3>
        <Button
          type="button"
          size="sm"
          variant="ghost"
          data-testid="images-builds-refresh"
          onClick={builds.refresh}
        >
          Refresh
        </Button>
      </div>
      <p className={cn('text-muted-foreground', chromeSansRole('secondary'))}>
        Builds run in the Server&apos;s durable build directory. History is read from the
        Server one page at a time; stage, attempts and measured counts survive navigation
        and reconnect, and no percentage is invented while mkfs.erofs runs.
      </p>
      <BuildSubmitForm onSubmitted={builds.refresh} />
      <BuildHistoryFilters builds={builds} />
      {builds.actionError ? (
        <p className="text-destructive" data-testid="image-builds-action-error">
          {builds.actionError}
        </p>
      ) : null}
      {builds.error ? (
        <p className="text-destructive" data-testid="images-builds-error">
          {builds.error}
        </p>
      ) : (
        <BuildHistoryResults
          builds={builds}
          selectedId={selectedId}
          retained={retained}
          retainedOnly={retainedOnly}
          onSelect={select}
          onDeselect={() => setSelectedId(null)}
        />
      )}
      <BuildHistoryPager builds={builds} />
    </div>
  );
}

function ImagesLibraryHeader({
  page,
  onOpenPull,
}: {
  page: ImageLibraryPageState;
  onOpenPull?: () => void;
}) {
  return (
    <div className="flex min-w-0 flex-col gap-[var(--nession-shell-space-2)] border-b border-border p-[var(--nession-shell-space-3)]">
      <div className="flex min-w-0 items-center justify-between gap-[var(--nession-shell-space-2)]">
        <h2 className={cn('min-w-0', chromeSansRole('title'))}>Image Library</h2>
        <Button
          type="button"
          size="icon"
          variant="ghost"
          aria-label="Refresh image inventory"
          data-testid="images-refresh"
          onClick={page.refresh}
        >
          <RefreshCw aria-hidden="true" />
        </Button>
        {onOpenPull && (
          <Button
            type="button"
            size="sm"
            variant="outline"
            data-testid="images-pull-open"
            onClick={() => onOpenPull()}
          >
            <Download aria-hidden="true" />
            Pull image
          </Button>
        )}
      </div>
      <p className={cn('text-muted-foreground', chromeSansRole('secondary'))}>
        Server-owned immutable images and mutable Tags. Agent cache readiness is observed
        separately for the current Session&apos;s Agent.
      </p>
      <Input
        type="search"
        value={page.query}
        placeholder="Search alias, tag, digest or source"
        aria-label="Search images"
        data-testid="images-search"
        onChange={(event) => page.setQuery(event.target.value)}
      />
      <Input
        type="search"
        value={page.repository}
        placeholder="Filter by repository"
        aria-label="Filter by repository"
        data-testid="images-repository"
        onChange={(event) => page.setRepository(event.target.value)}
      />
    </div>
  );
}

function ImagesLibraryPager({ page }: { page: ImageLibraryPageState }) {
  return (
    <div className="flex items-center justify-between gap-[var(--nession-shell-space-2)] border-t border-border p-[var(--nession-shell-space-2)]">
      <span
        className={cn('text-muted-foreground', chromeSansRole('caption'))}
        data-testid="images-page-label"
      >
        {page.total === 0
          ? '0 images'
          : `${page.offset + 1}–${page.offset + page.entries.length} of ${page.total}`}
      </span>
      <span className="flex items-center gap-[var(--nession-shell-space-1)]">
        <Button
          type="button"
          size="sm"
          variant="outline"
          disabled={!page.hasPrevious || page.loading}
          data-testid="images-previous"
          onClick={page.previous}
        >
          <ChevronLeft aria-hidden="true" /> Previous
        </Button>
        <Button
          type="button"
          size="sm"
          variant="outline"
          disabled={!page.hasNext || page.loading}
          data-testid="images-next"
          onClick={page.next}
        >
          Next <ChevronRight aria-hidden="true" />
        </Button>
      </span>
    </div>
  );
}

function ImagesLibraryRows({
  page,
  expandedImageId,
  onExpand,
  onMountImage,
}: {
  page: ImageLibraryPageState;
  expandedImageId: string | null;
  onExpand: (imageId: string | null) => void;
  onMountImage?: (digest: string) => void;
}) {
  return (
    <div className="flex min-w-0 flex-col p-[var(--nession-shell-space-1)]">
      {page.entries.map((entry) => {
        const expanded = entry.image.image_id === expandedImageId;
        const mountDigest = entry.manifest_digest ?? entry.image.digest ?? null;
        return (
          <div key={entry.image.image_id} className="min-w-0">
            <ImageRow
              entry={entry}
              expanded={expanded}
              onToggle={() => onExpand(expanded ? null : entry.image.image_id)}
            />
            {expanded ? (
              <div
                id={`image-detail-${entry.image.image_id}`}
                data-testid="image-detail-row"
                className="min-w-0 pb-[var(--nession-shell-space-2)] pt-[var(--nession-shell-space-1)] flex flex-col gap-[var(--nession-shell-space-2)]"
              >
                {onMountImage && entry.image.status === 'ready' && mountDigest && (
                  <div className="flex justify-end px-[var(--nession-shell-space-2)]">
                    <Button
                      type="button"
                      size="sm"
                      variant="outline"
                      data-testid="image-row-mount"
                      onClick={() => onMountImage(mountDigest)}
                    >
                      <HardDrive aria-hidden="true" />
                      Mount in Session
                    </Button>
                  </div>
                )}
                <ImagesDetail entry={entry} onTagsChanged={page.refresh} />
              </div>
            ) : null}
          </div>
        );
      })}
    </div>
  );
}

export function ImagesLibraryPanel({
  page,
  expandedImageId,
  onExpand,
  onOpenPull,
  onMountImage,
}: {
  page: ImageLibraryPageState;
  expandedImageId: string | null;
  onExpand: (imageId: string | null) => void;
  onOpenPull?: () => void;
  onMountImage?: (digest: string) => void;
}) {
  return (
    <section
      data-testid="images-list"
      aria-label="Server image inventory"
      className="flex min-w-0 flex-col"
    >
      <ImagesLibraryHeader page={page} onOpenPull={onOpenPull} />
      {page.error ? (
        <div className="flex flex-col items-start gap-[var(--nession-shell-space-2)] p-[var(--nession-shell-space-4)]">
          <p
            className={cn('text-destructive', chromeSansRole('secondary'))}
            data-testid="images-error"
          >
            {page.error}
          </p>
          <Button type="button" variant="outline" onClick={page.refresh}>
            Retry
          </Button>
        </div>
      ) : page.loading && page.entries.length === 0 ? (
        <p
          className={cn('p-[var(--nession-shell-space-4)] text-muted-foreground', chromeSansRole('secondary'))}
          data-testid="images-loading"
        >
          Reading the Server image inventory…
        </p>
      ) : page.entries.length === 0 ? (
        <DetailEmpty data-testid="images-empty">
          {page.query.trim() || page.repository.trim()
            ? 'No image matches this search.'
            : 'This Server currently holds no images.'}
        </DetailEmpty>
      ) : (
        <ImagesLibraryRows
          page={page}
          expandedImageId={expandedImageId}
          onExpand={onExpand}
          onMountImage={onMountImage}
        />
      )}
      <ImagesLibraryPager page={page} />
    </section>
  );
}

/**
 * The reusable Server Images management panel (#3181, #3408, #4887).
 *
 * The Image Library is a single list: activating a row expands its details
 * immediately underneath that row, and one row is expanded at a time. Builds
 * is the durable #3334 build surface. The owning Session's Sandbox supplies
 * the Agent-scoped Distribution and Session-scoped Mounts views.
 */
export function ImagesPanel({
  experience,
  distribution,
  mounts,
  onMountImage,
}: {
  experience: 'web' | 'app';
  distribution?: React.ReactNode;
  mounts?: React.ReactNode;
  onMountImage?: (digest: string) => void;
}) {
  const page = useImageLibraryPage(IMAGE_PAGE_SIZE);
  const builds = useImageBuilds(IMAGE_PAGE_SIZE);
  const sections: readonly ('library' | 'builds' | 'distribution' | 'mounts')[] = [
    'library',
    'builds',
    ...(distribution ? (['distribution'] as const) : []),
    ...(mounts ? (['mounts'] as const) : []),
  ];
  const [section, setSection] = useState<'library' | 'builds' | 'distribution' | 'mounts'>(
    'library',
  );
  const [expandedImageId, setExpandedImageId] = useState<string | null>(null);
  const [pullOpen, setPullOpen] = useState(false);
  return (
    <div
      data-testid="images-panel"
      data-experience={experience}
      className="flex min-w-0 flex-col gap-[var(--nession-shell-space-3)]"
    >
      <div className="flex min-w-0 flex-wrap items-center gap-[var(--nession-shell-space-1)]">
        {sections.map((id) => (
          <Button
            key={id}
            type="button"
            size="sm"
            variant={section === id ? 'secondary' : 'ghost'}
            data-testid={`images-section-${id}`}
            aria-pressed={section === id}
            onClick={() => setSection(id)}
          >
            {id === 'library'
              ? 'Library'
              : id === 'builds'
                ? 'Builds'
                : id === 'distribution'
                  ? 'Distribution'
                  : 'Mounts'}
          </Button>
        ))}
      </div>
      {section === 'library' ? (
        <ImagesLibraryPanel
          page={page}
          expandedImageId={expandedImageId}
          onExpand={setExpandedImageId}
          onOpenPull={() => setPullOpen(true)}
          onMountImage={onMountImage}
        />
      ) : section === 'builds' ? (
        <ImagesBuildsPanel builds={builds} />
      ) : section === 'distribution' ? (
        distribution
      ) : (
        mounts
      )}
      <ImagePullDialog
        open={pullOpen}
        onOpenChange={setPullOpen}
        onPulled={page.refresh}
        onPullAndMount={onMountImage}
      />
    </div>
  );
}

/** The Images capability's Workspace surface; the Sandbox embeds the panel. */
export function ImagesWorkspace({
  ctx,
}: {
  ctx: WorkspaceViewProps['ctx'];
  depth?: unknown;
}) {
  if (ctx.experience === 'web') {
    return (
      <WorkspaceBoundedScrollport
        data-testid="images-workspace"
        viewportClassName="h-full min-w-0"
        className="flex flex-col gap-[var(--nession-shell-space-3)] p-[var(--nession-shell-space-4)]"
      >
        <ImagesPanel experience={ctx.experience} />
      </WorkspaceBoundedScrollport>
    );
  }
  return (
    <div
      data-testid="images-workspace"
      className="flex min-w-0 flex-col gap-[var(--nession-shell-space-3)] p-[var(--nession-shell-space-3)]"
    >
      <ImagesPanel experience={ctx.experience} />
    </div>
  );
}

/** Web layout entry: no shell chrome of its own. */
export function ImagesWebLayout({ ctx }: WorkspaceViewProps) {
  return <ImagesWorkspace ctx={ctx} />;
}

/** App layout entry: the one page header is the shell's. */
export function ImagesAppLayout({ ctx }: WorkspaceViewProps) {
  return <ImagesWorkspace ctx={ctx} />;
}
