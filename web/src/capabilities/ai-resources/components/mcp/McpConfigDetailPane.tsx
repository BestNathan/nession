import { Pencil, RefreshCw, Share2, Trash2 } from 'lucide-react';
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
import type { McpConfigDetail, McpConfigError } from '../../McpConfigPlugin';
import { mcpAdapterLabel, mcpTransportLabel } from '../../mcpConfigModel';
import {
  AI_GAP_2,
  AI_ICON_SM,
  AI_PAD_DETAIL,
  AI_TEXT_CAPTION,
  AI_TEXT_SECONDARY,
} from '../aiStyles';

function McpDetailHeader({
  detail,
  onEdit,
  onShare,
  onRemove,
  onResync,
}: {
  detail: McpConfigDetail;
  onEdit: (detail: McpConfigDetail) => void;
  onShare: (detail: McpConfigDetail) => void;
  onRemove: (detail: McpConfigDetail) => void;
  onResync: (detail: McpConfigDetail) => void;
}) {
  return (
    <DetailHeader
      eyebrow={`MCP config · ${mcpAdapterLabel(detail.instance.adapter)}`}
      title={detail.instance.name}
      titleTestId="ai-mcp-detail-title"
      description="Configuration facts only — reachability, tool discovery, and execution are never run here."
      badges={
        <>
          <Badge variant="secondary">{mcpTransportLabel(detail.definition.transport)}</Badge>
          <Badge variant="outline">{detail.instance.format.toUpperCase()}</Badge>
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
      meta={detail.instance.config_path}
    >
      <div className={cn('flex flex-wrap', AI_GAP_2)}>
        <Button type="button" size="sm" data-testid="ai-mcp-action-share" onClick={() => onShare(detail)}>
          <Share2 className={AI_ICON_SM} aria-hidden="true" />
          Copy to adapter
        </Button>
        <Button
          type="button"
          size="sm"
          variant="outline"
          data-testid="ai-mcp-action-edit"
          disabled={!detail.instance.writable}
          onClick={() => onEdit(detail)}
        >
          <Pencil className={AI_ICON_SM} aria-hidden="true" />
          Edit
        </Button>
        {detail.binding ? (
          <Button
            type="button"
            size="sm"
            variant="outline"
            data-testid="ai-mcp-action-resync"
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
          data-testid="ai-mcp-action-remove"
          onClick={() => onRemove(detail)}
        >
          <Trash2 className={AI_ICON_SM} aria-hidden="true" />
          Remove
        </Button>
      </div>
    </DetailHeader>
  );
}

function McpConfigurationFacts({ detail }: { detail: McpConfigDetail }) {
  const { definition, instance } = detail;
  return (
    <DetailSection title="Configuration Facts">
      <DetailFacts>
        <DetailFact label="Adapter">{mcpAdapterLabel(instance.adapter)}</DetailFact>
        <DetailFact label="Config file" mono>{instance.config_path}</DetailFact>
        <DetailFact label="Format">{instance.format.toUpperCase()}</DetailFact>
        <DetailFact label="Transport">{mcpTransportLabel(definition.transport)}</DetailFact>
        {definition.command ? <DetailFact label="Command" mono>{definition.command}</DetailFact> : null}
        {definition.args.length > 0 ? (
          <DetailFact label="Args" mono>{definition.args.join(' ')}</DetailFact>
        ) : null}
        {definition.cwd ? <DetailFact label="Working dir" mono>{definition.cwd}</DetailFact> : null}
        {definition.url ? <DetailFact label="URL" mono>{definition.url}</DetailFact> : null}
        {definition.bearer_token_env_var ? (
          <DetailFact label="Bearer env var" mono>{definition.bearer_token_env_var}</DetailFact>
        ) : null}
        {definition.enabled !== undefined ? (
          <DetailFact label="Enabled">{definition.enabled ? 'Yes' : 'No'}</DetailFact>
        ) : null}
        <DetailFact label="Revision" mono>{instance.revision.slice(0, 12)}</DetailFact>
        <DetailFact label="Client load state">Unknown (not probed)</DetailFact>
      </DetailFacts>
    </DetailSection>
  );
}

function McpCredentialsSection({ detail }: { detail: McpConfigDetail }) {
  const { env_entries: envEntries, header_entries: headerEntries } = detail.definition;
  return (
    <DetailSection title="Credentials & Environment (Redacted)">
      {envEntries.length === 0 && headerEntries.length === 0 ? (
        <p className={cn('text-muted-foreground', AI_TEXT_CAPTION)}>
          No env or header entries configured.
        </p>
      ) : (
        <DetailFacts>
          {envEntries.map((e) => (
            <DetailFact key={`env-${e.key}`} label={`env.${e.key}`} mono>
              {e.masked_preview}
            </DetailFact>
          ))}
          {headerEntries.map((h) => (
            <DetailFact key={`header-${h.key}`} label={`header.${h.key}`} mono>
              {h.masked_preview}
            </DetailFact>
          ))}
        </DetailFacts>
      )}
    </DetailSection>
  );
}

export function McpConfigDetailPane({
  detail,
  loading,
  error,
  onEdit,
  onShare,
  onRemove,
  onResync,
  testId = 'ai-mcp-detail',
}: {
  detail: McpConfigDetail | null;
  loading: boolean;
  error: McpConfigError | null;
  onEdit: (detail: McpConfigDetail) => void;
  onShare: (detail: McpConfigDetail) => void;
  onRemove: (detail: McpConfigDetail) => void;
  onResync: (detail: McpConfigDetail) => void;
  testId?: string;
}) {
  return (
    <WorkspaceBoundedScrollport className={AI_PAD_DETAIL} data-testid={testId}>
      {loading ? (
        <p className={cn('text-muted-foreground', AI_TEXT_SECONDARY)}>Loading MCP config details…</p>
      ) : error ? (
        <DetailNote data-testid="ai-mcp-detail-error">{error.message}</DetailNote>
      ) : !detail ? (
        <DetailEmpty>
          Select an MCP configuration entry to inspect its native file facts, redacted credentials, and sharing options.
        </DetailEmpty>
      ) : (
        <DetailSurface data-testid="ai-mcp-detail-surface">
          <McpDetailHeader
            detail={detail}
            onEdit={onEdit}
            onShare={onShare}
            onRemove={onRemove}
            onResync={onResync}
          />
          <McpConfigurationFacts detail={detail} />
          <McpCredentialsSection detail={detail} />
          {detail.definition.preserved_extra_fields.length > 0 ? (
            <DetailNote data-testid="ai-mcp-extra-fields">
              Preserved client-specific fields on edit:{' '}
              {detail.definition.preserved_extra_fields.join(', ')}.
            </DetailNote>
          ) : null}
        </DetailSurface>
      )}
    </WorkspaceBoundedScrollport>
  );
}
