import { useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { useAtom } from 'jotai';
import { Button } from '@/components/ui/button';
import type {
  WorkspaceAppViewProps,
  WorkspaceContext,
  WorkspaceDepthControl,
} from '@/app/workspace/workspaceContext';
import type { AiResourcesDomainTab } from '../identity';
import {
  aiActiveTabAtom,
  mcpConfigSearchAtom,
  mcpConfigSourceFilterAtom,
  skillsSearchAtom,
  skillsSourceFilterAtom,
} from '../state/aiResourcesAtom';
import { useSkillsInventory, type SkillsSessionScope } from '../hooks/useSkillsInventory';
import { useMcpConfigInventory } from '../hooks/useMcpConfigInventory';
import { useSkillsDialogActions } from '../hooks/useSkillsDialogActions';
import { useMcpDialogActions } from '../hooks/useMcpDialogActions';
import { filterSkillGroups } from '../skillsModel';
import { filterMcpGroups } from '../mcpConfigModel';
import { skillsApi } from '../SkillsPlugin';
import { SkillsMasterList } from './skills/SkillsMasterList';
import { SkillDetailPane } from './skills/SkillDetailPane';
import {
  SkillEditDialog,
  SkillInstallDialog,
  SkillRemoveDialog,
  SkillShareDialog,
} from './skills/SkillsDialogs';
import { McpConfigMasterList } from './mcp/McpConfigMasterList';
import { McpConfigDetailPane } from './mcp/McpConfigDetailPane';
import {
  McpConfigEditorDialog,
  McpConfigRemoveDialog,
  McpConfigShareDialog,
} from './mcp/McpConfigDialogs';
import { cn } from '@/shared/lib/utils';
import { AI_GAP_1, AI_GAP_2, AI_PAD_ROW, AI_RADIUS_SURFACE, AI_TEXT_CAPTION } from './aiStyles';

function AiResourcesTabBar({
  activeTab,
  ctx,
  onSelectTab,
}: {
  activeTab: AiResourcesDomainTab;
  ctx: WorkspaceContext;
  onSelectTab: (tab: AiResourcesDomainTab) => void;
}) {
  return (
    <div
      className={cn(
        'flex min-w-0 items-center justify-between px-[length:var(--nession-shell-space-3)] pt-[length:var(--nession-shell-space-2)]',
        AI_GAP_2,
      )}
      data-testid="ai-resources-tabs"
    >
      <div className={cn('flex items-center', AI_GAP_1)} role="tablist" aria-label="AI resource domains">
        <Button
          type="button"
          role="tab"
          size="sm"
          aria-selected={activeTab === 'skills'}
          variant={activeTab === 'skills' ? 'secondary' : 'ghost'}
          data-testid="ai-tab-skills"
          onClick={() => onSelectTab('skills')}
        >
          Skills
        </Button>
        <Button
          type="button"
          role="tab"
          size="sm"
          aria-selected={activeTab === 'mcp'}
          variant={activeTab === 'mcp' ? 'secondary' : 'ghost'}
          data-testid="ai-tab-mcp"
          onClick={() => onSelectTab('mcp')}
        >
          MCP
        </Button>
      </div>
      <span className={cn('truncate text-muted-foreground', AI_TEXT_CAPTION)} data-testid="ai-session-context">
        {ctx.session
          ? `${ctx.session.session_name} · ${ctx.agent?.display_name ?? ctx.agent?.agent_id ?? ''}`
          : 'No Session'}
      </span>
    </div>
  );
}

function AiResourcesNotices({
  feedback,
  skillsStale,
  mcpStale,
  onDismissFeedback,
}: {
  feedback: string | null;
  skillsStale: string | null;
  mcpStale: string | null;
  onDismissFeedback: () => void;
}) {
  return (
    <>
      {feedback ? (
        <div
          role="status"
          data-testid="ai-resources-feedback"
          className={cn(
            'mx-[length:var(--nession-shell-space-3)] mt-[length:var(--nession-shell-space-2)] flex items-center justify-between bg-muted/60',
            AI_GAP_2,
            AI_PAD_ROW,
            AI_RADIUS_SURFACE,
            AI_TEXT_CAPTION,
          )}
        >
          <span className="min-w-0">{feedback}</span>
          <button
            type="button"
            className="shrink-0 text-muted-foreground hover:text-foreground"
            onClick={() => onDismissFeedback()}
          >
            Dismiss
          </button>
        </div>
      ) : null}
      {skillsStale ? (
        <div
          role="status"
          data-testid="ai-skills-stale-notice"
          className={cn(
            'mx-[length:var(--nession-shell-space-3)] mt-[length:var(--nession-shell-space-2)] bg-muted',
            AI_PAD_ROW,
            AI_RADIUS_SURFACE,
            AI_TEXT_CAPTION,
          )}
        >
          {skillsStale}
        </div>
      ) : null}
      {mcpStale ? (
        <div
          role="status"
          data-testid="ai-mcp-stale-notice"
          className={cn(
            'mx-[length:var(--nession-shell-space-3)] mt-[length:var(--nession-shell-space-2)] bg-muted',
            AI_PAD_ROW,
            AI_RADIUS_SURFACE,
            AI_TEXT_CAPTION,
          )}
        >
          {mcpStale}
        </div>
      ) : null}
    </>
  );
}

function AiResourcesDialogs({
  skillDialogs,
  mcpDialogs,
}: {
  skillDialogs: ReturnType<typeof useSkillsDialogActions>;
  mcpDialogs: ReturnType<typeof useMcpDialogActions>;
}) {
  return (
    <>
      <SkillInstallDialog
        open={skillDialogs.installOpen}
        expired={skillDialogs.expired}
        busy={skillDialogs.busy}
        error={skillDialogs.error}
        onClose={skillDialogs.closeAll}
        onSubmit={skillDialogs.onInstall}
      />
      <SkillEditDialog
        detail={skillDialogs.editTarget}
        expired={skillDialogs.expired}
        busy={skillDialogs.busy}
        error={skillDialogs.error}
        onClose={skillDialogs.closeAll}
        onSubmit={skillDialogs.onEdit}
      />
      <SkillShareDialog
        detail={skillDialogs.shareTarget}
        preview={skillDialogs.sharePreview}
        expired={skillDialogs.expired}
        busy={skillDialogs.busy}
        error={skillDialogs.error}
        onClose={skillDialogs.closeAll}
        onRequestPreview={skillDialogs.onSharePreview}
        onApply={skillDialogs.onShareApply}
      />
      <SkillRemoveDialog
        detail={skillDialogs.removeTarget}
        expired={skillDialogs.expired}
        busy={skillDialogs.busy}
        error={skillDialogs.error}
        onClose={skillDialogs.closeAll}
        onConfirm={skillDialogs.onRemove}
      />
      <McpConfigEditorDialog
        open={mcpDialogs.editorOpen}
        editingDetail={mcpDialogs.editTarget}
        expired={mcpDialogs.expired}
        busy={mcpDialogs.busy}
        error={mcpDialogs.error}
        onClose={mcpDialogs.closeAll}
        onSubmit={mcpDialogs.onSave}
      />
      <McpConfigShareDialog
        detail={mcpDialogs.shareTarget}
        preview={mcpDialogs.sharePreview}
        expired={mcpDialogs.expired}
        busy={mcpDialogs.busy}
        error={mcpDialogs.error}
        onClose={mcpDialogs.closeAll}
        onRequestPreview={mcpDialogs.onSharePreview}
        onApply={mcpDialogs.onShareApply}
      />
      <McpConfigRemoveDialog
        detail={mcpDialogs.removeTarget}
        expired={mcpDialogs.expired}
        busy={mcpDialogs.busy}
        error={mcpDialogs.error}
        onClose={mcpDialogs.closeAll}
        onConfirm={mcpDialogs.onRemove}
      />
    </>
  );
}

function makeSkillFileReaders(scope: SkillsSessionScope | null) {
  return {
    listFiles: async (id: string) => {
      if (!scope) {
        return [];
      }
      const reply = await skillsApi.listFiles({
        session_id: scope.sessionId,
        expected_instance_id: scope.instanceId,
        skill_instance_id: id,
      });
      if (!reply.ok) {
        throw new Error(reply.error?.message ?? 'Failed to list files');
      }
      return reply.files;
    },
    readFile: async (id: string, relPath: string) => {
      if (!scope) {
        return '';
      }
      const reply = await skillsApi.readFile({
        session_id: scope.sessionId,
        expected_instance_id: scope.instanceId,
        skill_instance_id: id,
        relative_path: relPath,
      });
      if (!reply.ok) {
        throw new Error(reply.error?.message ?? 'Failed to read file');
      }
      return reply.content ?? '';
    },
  };
}

function useAppDetailDepth(args: {
  experience: 'web' | 'app';
  depth?: WorkspaceDepthControl;
  appDetailOpen: boolean;
  activeTab: AiResourcesDomainTab;
  skillName?: string;
  mcpName?: string;
  setAppDetailOpen: (open: boolean) => void;
}) {
  const { experience, depth, appDetailOpen, activeTab, skillName, mcpName, setAppDetailOpen } = args;
  useEffect(() => {
    if (experience !== 'app' || !depth) {
      return;
    }
    if (!appDetailOpen) {
      depth.setPush(null);
      return;
    }
    const title = activeTab === 'skills' ? (skillName ?? 'Skill detail') : (mcpName ?? 'MCP detail');
    depth.setPush({
      title,
      subtitle: activeTab === 'skills' ? 'AI · Skills' : 'AI · MCP',
      backLabel: 'Back to AI',
      onLeave: () => setAppDetailOpen(false),
    });
    return () => {
      depth.setPush(null);
    };
  }, [experience, depth, appDetailOpen, activeTab, skillName, mcpName, setAppDetailOpen]);
}

function AiResourcesPanels(args: {
  activeTab: AiResourcesDomainTab;
  experience: 'web' | 'app';
  appDetailOpen: boolean;
  hasSession: boolean;
  online: boolean;
  scope: SkillsSessionScope | null;
  skills: ReturnType<typeof useSkillsInventory>;
  mcp: ReturnType<typeof useMcpConfigInventory>;
  skillDialogs: ReturnType<typeof useSkillsDialogActions>;
  mcpDialogs: ReturnType<typeof useMcpDialogActions>;
  setAppDetailOpen: (open: boolean) => void;
  renderMasterDetail?: (master: ReactNode, detail: ReactNode) => ReactNode;
}) {
  const [skillsSearch, setSkillsSearch] = useAtom(skillsSearchAtom);
  const [skillsFilter, setSkillsFilter] = useAtom(skillsSourceFilterAtom);
  const [mcpSearch, setMcpSearch] = useAtom(mcpConfigSearchAtom);
  const [mcpFilter, setMcpFilter] = useAtom(mcpConfigSourceFilterAtom);
  const { skills, mcp, skillDialogs, mcpDialogs, experience, setAppDetailOpen } = args;
  const filteredSkills = useMemo(() => filterSkillGroups(skills.groups, skillsFilter, skillsSearch), [skills.groups, skillsFilter, skillsSearch]);
  const filteredMcp = useMemo(() => filterMcpGroups(mcp.groups, mcpFilter, mcpSearch), [mcp.groups, mcpFilter, mcpSearch]);
  const readers = makeSkillFileReaders(args.scope);

  const master =
    args.activeTab === 'skills' ? (
      <SkillsMasterList
        adapters={skills.adapters}
        groups={filteredSkills}
        partialErrors={skills.partialErrors}
        error={skills.error}
        selectedId={skills.selectedId}
        sourceFilter={skillsFilter}
        searchQuery={skillsSearch}
        loading={skills.refreshing}
        online={args.online}
        hasSession={args.hasSession}
        onSourceFilterChange={setSkillsFilter}
        onSearchChange={setSkillsSearch}
        onSelect={(id) => { void skills.selectInstance(id); if (experience === 'app') { setAppDetailOpen(true); } }}
        onRefresh={() => void skills.refresh()}
        onInstall={skillDialogs.openInstall}
      />
    ) : (
      <McpConfigMasterList
        adapters={mcp.adapters}
        groups={filteredMcp}
        partialErrors={mcp.partialErrors}
        error={mcp.error}
        selectedId={mcp.selectedId}
        sourceFilter={mcpFilter}
        searchQuery={mcpSearch}
        loading={mcp.refreshing}
        online={args.online}
        hasSession={args.hasSession}
        onSourceFilterChange={setMcpFilter}
        onSearchChange={setMcpSearch}
        onSelect={(id) => { void mcp.selectInstance(id); if (experience === 'app') { setAppDetailOpen(true); } }}
        onRefresh={() => void mcp.refresh()}
        onAdd={mcpDialogs.openAdd}
      />
    );

  const detail =
    args.activeTab === 'skills' ? (
      <SkillDetailPane
        detail={skills.detail}
        loading={skills.detailLoading}
        error={skills.detailError}
        onEdit={skillDialogs.openEdit}
        onShare={skillDialogs.openShare}
        onRemove={skillDialogs.openRemove}
        onResync={(d) => void skillDialogs.onResync(d)}
        onListFiles={readers.listFiles}
        onReadFile={readers.readFile}
      />
    ) : (
      <McpConfigDetailPane
        detail={mcp.detail}
        loading={mcp.detailLoading}
        error={mcp.detailError}
        onEdit={mcpDialogs.openEdit}
        onShare={mcpDialogs.openShare}
        onRemove={mcpDialogs.openRemove}
        onResync={(d) => void mcpDialogs.onResync(d)}
      />
    );

  if (experience === 'web' && args.renderMasterDetail) {
    return args.renderMasterDetail(master, detail);
  }
  return args.appDetailOpen ? detail : master;
}

function AiResourcesWorkspaceBody({
  ctx,
  experience,
  depth,
  renderMasterDetail,
}: {
  ctx: WorkspaceContext;
  experience: 'web' | 'app';
  depth?: WorkspaceDepthControl;
  renderMasterDetail?: (master: ReactNode, detail: ReactNode) => ReactNode;
}) {
  const [activeTab, setActiveTab] = useAtom(aiActiveTabAtom);
  const [appDetailOpen, setAppDetailOpen] = useState(false);
  const [feedback, setFeedback] = useState<string | null>(null);
  const hasSession = ctx.session !== null;
  const online = Boolean(ctx.agent && ctx.agent.status === 'online');
  const sessionId = ctx.session?.session_id ?? '';
  const instanceId = ctx.session?.instance_id ?? '';
  const agentId = ctx.agent?.agent_id ?? ctx.session?.agent_id ?? '';
  const scopeKey = `${agentId}\0${sessionId}\0${instanceId}`;
  const scope = useMemo(() => (ctx.session ? { sessionId, instanceId, agentId, online } : null), [ctx.session, sessionId, instanceId, agentId, online]);

  const skills = useSkillsInventory(scope, activeTab === 'skills');
  const mcp = useMcpConfigInventory(scope, activeTab === 'mcp');
  const skillDialogs = useSkillsDialogActions({ scope, handleMutationOutcome: skills.handleMutationOutcome, refresh: skills.refresh, setDetail: skills.setDetail, setFeedback, setAppDetailOpen });
  const mcpDialogs = useMcpDialogActions({ scope, handleMutationOutcome: mcp.handleMutationOutcome, refresh: mcp.refresh, setDetail: mcp.setDetail, setFeedback, setAppDetailOpen });

  const prevScopeRef = useRef(scopeKey);
  useEffect(() => {
    if (prevScopeRef.current !== scopeKey) {
      prevScopeRef.current = scopeKey;
      setAppDetailOpen(false);
      skillDialogs.expireOpen();
      mcpDialogs.expireOpen();
      setFeedback('Session changed. Previous selections and preview tokens were cleared.');
    }
  }, [scopeKey, skillDialogs, mcpDialogs]);

  useAppDetailDepth({ experience, depth, appDetailOpen, activeTab, skillName: skills.detail?.instance.name, mcpName: mcp.detail?.instance.name, setAppDetailOpen });

  return (
    <div className="flex h-full min-h-0 flex-col" data-testid={experience === 'app' ? 'ai-resources-app' : 'ai-resources-web'}>
      <AiResourcesTabBar activeTab={activeTab} ctx={ctx} onSelectTab={(tab) => { setActiveTab(tab); setAppDetailOpen(false); }} />
      <AiResourcesNotices feedback={feedback} skillsStale={skills.staleNotice?.message ?? null} mcpStale={mcp.staleNotice?.message ?? null} onDismissFeedback={() => setFeedback(null)} />
      <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
        <AiResourcesPanels activeTab={activeTab} experience={experience} appDetailOpen={appDetailOpen} hasSession={hasSession} online={online} scope={scope} skills={skills} mcp={mcp} skillDialogs={skillDialogs} mcpDialogs={mcpDialogs} setAppDetailOpen={setAppDetailOpen} renderMasterDetail={renderMasterDetail} />
      </div>
      <AiResourcesDialogs skillDialogs={skillDialogs} mcpDialogs={mcpDialogs} />
    </div>
  );
}

export function AiResourcesWebLayout({
  ctx,
  renderMasterDetail,
}: {
  ctx: WorkspaceContext;
  renderMasterDetail: (master: ReactNode, detail: ReactNode) => ReactNode;
}) {
  return <AiResourcesWorkspaceBody ctx={ctx} experience="web" renderMasterDetail={renderMasterDetail} />;
}

export function AiResourcesAppLayout({ ctx, depth }: WorkspaceAppViewProps) {
  return <AiResourcesWorkspaceBody ctx={ctx} experience="app" depth={depth} />;
}
