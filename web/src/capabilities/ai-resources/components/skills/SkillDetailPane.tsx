import { useState } from 'react';
import { FolderOpen, GitBranch, Pencil, RefreshCw, Share2, Trash2 } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { Badge } from '@/components/ui/badge';
import {
  DetailEmpty,
  DetailFact,
  DetailFacts,
  DetailHeader,
  DetailNote,
  DetailSection,
  DetailSurface,
} from '@/components/ui/resource-detail';
import { WorkspaceBoundedScrollport } from '@/components/ui/workspace-scrollport';
import { cn } from '@/shared/lib/utils';
import type { SkillDetail, SkillError, SkillFileEntry } from '../../SkillsPlugin';
import { skillAdapterLabel, skillShareModeLabel } from '../../skillsModel';
import {
  AI_GAP_1,
  AI_GAP_2,
  AI_ICON_SM,
  AI_PAD_COMPACT,
  AI_PAD_DETAIL,
  AI_PAD_PANEL,
  AI_RADIUS_CONTROL,
  AI_RADIUS_SURFACE,
  AI_TEXT_CAPTION,
  AI_TEXT_MONO_CODE,
  AI_TEXT_MONO_META,
  AI_TEXT_SECONDARY,
} from '../aiStyles';

function SkillDetailHeader({
  detail,
  onEdit,
  onShare,
  onRemove,
  onResync,
}: {
  detail: SkillDetail;
  onEdit: (detail: SkillDetail) => void;
  onShare: (detail: SkillDetail) => void;
  onRemove: (detail: SkillDetail) => void;
  onResync: (detail: SkillDetail) => void;
}) {
  return (
    <DetailHeader
      eyebrow={`Skill · ${skillAdapterLabel(detail.instance.adapter)}`}
      title={detail.instance.name}
      titleTestId="ai-skill-detail-title"
      description={detail.instance.description || 'No description provided in SKILL.md.'}
      badges={
        <>
          <Badge variant="secondary">{skillShareModeLabel(detail.instance.mode)}</Badge>
          <Badge variant="outline">{detail.instance.ownership}</Badge>
          {detail.instance.name_conflict ? (
            <Badge variant="destructive">Same-name conflict</Badge>
          ) : null}
          {detail.instance.copy_modified_locally ? (
            <Badge variant="destructive">Locally modified</Badge>
          ) : detail.instance.copy_out_of_sync ? (
            <Badge variant="outline">Out of sync</Badge>
          ) : null}
        </>
      }
      meta={detail.instance.directory_path}
    >
      <div className={cn('flex flex-wrap', AI_GAP_2)}>
        <Button type="button" size="sm" data-testid="ai-skill-action-share" onClick={() => onShare(detail)}>
          <Share2 className={AI_ICON_SM} aria-hidden="true" />
          Share
        </Button>
        <Button
          type="button"
          size="sm"
          variant="outline"
          data-testid="ai-skill-action-edit"
          disabled={!detail.instance.writable}
          onClick={() => onEdit(detail)}
        >
          <Pencil className={AI_ICON_SM} aria-hidden="true" />
          Edit
        </Button>
        {detail.instance.mode === 'copy' && detail.binding ? (
          <Button
            type="button"
            size="sm"
            variant="outline"
            data-testid="ai-skill-action-resync"
            onClick={() => onResync(detail)}
          >
            <RefreshCw className={AI_ICON_SM} aria-hidden="true" />
            Resync
          </Button>
        ) : null}
        <Button
          type="button"
          size="sm"
          variant="outline"
          data-testid="ai-skill-action-remove"
          onClick={() => onRemove(detail)}
        >
          <Trash2 className={AI_ICON_SM} aria-hidden="true" />
          {detail.instance.is_symlink ? 'Remove link' : 'Remove'}
        </Button>
      </div>
    </DetailHeader>
  );
}

function SkillLocationFacts({ detail }: { detail: SkillDetail }) {
  const { instance } = detail;
  return (
    <DetailSection title="Location & Provenance">
      <DetailFacts>
        <DetailFact label="Adapter">{skillAdapterLabel(instance.adapter)}</DetailFact>
        <DetailFact label="Directory" mono>{instance.directory_path}</DetailFact>
        {instance.resolved_path ? (
          <DetailFact label="Resolved target" mono>{instance.resolved_path}</DetailFact>
        ) : null}
        <DetailFact label="Revision" mono>{instance.revision.slice(0, 12)}</DetailFact>
        <DetailFact label="Size">
          {`${detail.file_count} file(s) · ${detail.total_bytes} bytes`}
        </DetailFact>
        <DetailFact label="Permissions">
          {instance.writable ? 'Read / Write' : 'Read-only'}
        </DetailFact>
        {instance.provenance?.commit_sha ? (
          <DetailFact label="Pinned commit">
            <span className={cn('inline-flex items-center', AI_GAP_1, AI_TEXT_MONO_META)}>
              <GitBranch className={AI_ICON_SM} aria-hidden="true" />
              {instance.provenance.commit_sha}
            </span>
          </DetailFact>
        ) : null}
      </DetailFacts>
    </DetailSection>
  );
}

function SkillFilesSection({
  instanceId,
  onListFiles,
  onReadFile,
}: {
  instanceId: string;
  onListFiles: (instanceId: string) => Promise<SkillFileEntry[]>;
  onReadFile: (instanceId: string, relPath: string) => Promise<string>;
}) {
  const [files, setFiles] = useState<SkillFileEntry[] | null>(null);
  const [filesLoading, setFilesLoading] = useState(false);
  const [previewFile, setPreviewFile] = useState<{ path: string; content: string } | null>(null);
  const [fileError, setFileError] = useState<string | null>(null);

  const handleLoadFiles = async () => {
    setFilesLoading(true);
    setFileError(null);
    try {
      setFiles(await onListFiles(instanceId));
    } catch (err) {
      setFileError(err instanceof Error ? err.message : 'Failed to list files');
    } finally {
      setFilesLoading(false);
    }
  };

  const handleReadFile = async (relPath: string) => {
    setFileError(null);
    try {
      const content = await onReadFile(instanceId, relPath);
      setPreviewFile({ path: relPath, content });
    } catch (err) {
      setFileError(err instanceof Error ? err.message : 'Failed to read file');
    }
  };

  return (
    <DetailSection
      title="Files"
      action={
        <Button
          type="button"
          size="sm"
          variant="ghost"
          data-testid="ai-skill-files-load"
          disabled={filesLoading}
          onClick={() => void handleLoadFiles()}
        >
          <FolderOpen className={AI_ICON_SM} aria-hidden="true" />
          {filesLoading ? 'Loading…' : 'Browse files'}
        </Button>
      }
    >
      {fileError ? (
        <p role="alert" className={cn('text-destructive', AI_TEXT_CAPTION)}>
          {fileError}
        </p>
      ) : null}
      {files ? (
        <ul className={cn('flex flex-col', AI_GAP_1)} role="list">
          {files.map((f) => (
            <li key={f.relative_path}>
              <button
                type="button"
                disabled={f.is_dir}
                onClick={() => void handleReadFile(f.relative_path)}
                className={cn(
                  'flex w-full items-center justify-between text-left hover:bg-muted/60 disabled:opacity-60',
                  AI_GAP_2,
                  AI_PAD_COMPACT,
                  AI_RADIUS_CONTROL,
                  AI_TEXT_MONO_META,
                )}
              >
                <span className="truncate">{f.relative_path}</span>
                <span className="shrink-0 text-muted-foreground">
                  {f.is_dir ? 'dir' : `${f.size_bytes} B`}
                </span>
              </button>
            </li>
          ))}
        </ul>
      ) : (
        <p className={cn('text-muted-foreground', AI_TEXT_CAPTION)}>
          Load directory contents on demand without scanning scripts.
        </p>
      )}
      {previewFile ? (
        <div className={cn('flex flex-col', AI_GAP_1)}>
          <p className={AI_TEXT_MONO_META}>{previewFile.path}</p>
          <pre className={cn('overflow-auto bg-muted/60', AI_PAD_PANEL, AI_RADIUS_SURFACE, AI_TEXT_MONO_CODE)}>
            {previewFile.content}
          </pre>
        </div>
      ) : null}
    </DetailSection>
  );
}

export function SkillDetailPane({
  detail,
  loading,
  error,
  onEdit,
  onShare,
  onRemove,
  onResync,
  onListFiles,
  onReadFile,
  testId = 'ai-skills-detail',
}: {
  detail: SkillDetail | null;
  loading: boolean;
  error: SkillError | null;
  onEdit: (detail: SkillDetail) => void;
  onShare: (detail: SkillDetail) => void;
  onRemove: (detail: SkillDetail) => void;
  onResync: (detail: SkillDetail) => void;
  onListFiles: (instanceId: string) => Promise<SkillFileEntry[]>;
  onReadFile: (instanceId: string, relPath: string) => Promise<string>;
  testId?: string;
}) {
  return (
    <WorkspaceBoundedScrollport className={AI_PAD_DETAIL} data-testid={testId}>
      {loading ? (
        <p className={cn('text-muted-foreground', AI_TEXT_SECONDARY)}>Loading Skill details…</p>
      ) : error ? (
        <DetailNote data-testid="ai-skill-detail-error">{error.message}</DetailNote>
      ) : !detail ? (
        <DetailEmpty>Select a Skill to inspect its location, sharing state, and files.</DetailEmpty>
      ) : (
        <DetailSurface data-testid="ai-skill-detail-surface">
          <SkillDetailHeader
            detail={detail}
            onEdit={onEdit}
            onShare={onShare}
            onRemove={onRemove}
            onResync={onResync}
          />
          {detail.affected_locations.length > 0 ? (
            <DetailNote data-testid="ai-skill-affected-note">
              Editing this Skill also affects {detail.affected_locations.length} linked location(s):{' '}
              {detail.affected_locations
                .map((l) => `${skillAdapterLabel(l.adapter)} (${l.directory_path})`)
                .join(', ')}
              .
            </DetailNote>
          ) : null}
          {detail.instance.error ? (
            <DetailNote data-testid="ai-skill-instance-error">{detail.instance.error}</DetailNote>
          ) : null}
          <SkillLocationFacts detail={detail} />
          <SkillFilesSection
            key={detail.instance.instance_id}
            instanceId={detail.instance.instance_id}
            onListFiles={onListFiles}
            onReadFile={onReadFile}
          />
          <DetailSection title="SKILL.md">
            <pre className={cn('overflow-auto bg-muted/60', AI_PAD_PANEL, AI_RADIUS_SURFACE, AI_TEXT_MONO_CODE)}>
              {detail.skill_md || '(empty)'}
            </pre>
          </DetailSection>
        </DetailSurface>
      )}
    </WorkspaceBoundedScrollport>
  );
}
