import { Bot, Briefcase, Clock, FileCog, FileText, FolderKanban, Settings2, Shield, Sparkles, UserRound, type LucideIcon } from 'lucide-react';
import { agyView } from '@/capabilities/agy';
import { chromeView } from '@/capabilities/chrome';
import { claudeCodeView } from '@/capabilities/claude-code';
import { codingAgentView } from '@/capabilities/coding-agent';
import { gitView } from '@/capabilities/git';
import { PROJECT_CAPABILITY_ID } from '@/capabilities/project';
import { ProjectWorkspace } from './ProjectWorkspaceView';
import { APP_WORKSPACE_VIEWS } from '../experiences/app/workspaceViews';
import { WEB_WORKSPACE_VIEWS } from '../experiences/web/workspaceViews';
import type { WorkspaceViewBinding, WorkspaceViewId } from './workspaceContext';

/**
 * Which capabilities get a Workspace view, in registration order, and the icon
 * their chrome shows.
 *
 * The icon lives here rather than beside the layouts because an icon is chrome,
 * and chrome belongs to the app layer: both experiences label these four
 * capabilities identically and only draw them differently. The layouts come
 * from the experiences themselves — `experiences/{web,app}/workspaceViews.tsx` —
 * which is where the Web/App difference for a workspace view is now expressed.
 *
 * The order is a deterministic tie-break between equally-present capabilities —
 * it is not priority, and it grants nothing: whether a capability appears, and
 * with what strength, comes from its provider's state and Nession's presence
 * policy (see `capabilities.ts`).
 */
const WORKSPACE_VIEWS: readonly {
  id: WorkspaceViewId;
  icon: LucideIcon;
  /** #4115: Files and Env are collections with their own internal scrollers. */
  appScroll?: 'document' | 'bounded';
}[] = [
  { id: 'files', icon: FileText, appScroll: 'bounded' },
  { id: 'session', icon: Settings2 },
  { id: 'agent', icon: UserRound },
  { id: 'env', icon: FileCog, appScroll: 'bounded' },
  { id: 'sandbox', icon: Shield },
  { id: 'timers', icon: Clock },
  { id: 'workers', icon: Bot },
  { id: 'ai', icon: Sparkles, appScroll: 'bounded' },
  { id: 'work', icon: Briefcase },
];

/**
 * Every Workspace view.
 *
 * Two kinds sit here, and the difference is the point. The four above differ
 * per experience, so each experience supplies half of the binding. Claude Code
 * and Git draw the same view in both, so they contribute their binding whole
 * (`capabilities/<name>/contribution.tsx`) — a capability whose view has no
 * experience difference does not need the app layer to write one for it.
 */
export const WORKSPACE_VIEW_BINDINGS: readonly WorkspaceViewBinding[] = [
  ...WORKSPACE_VIEWS.map(({ id, icon, appScroll }) => ({
    id,
    icon,
    // Omitted rather than `undefined`: the key set is the binding's own
    // declaration, and a document view declares no scroll mode.
    ...(appScroll === undefined ? {} : { appScroll }),
    layout: { web: WEB_WORKSPACE_VIEWS[id], app: APP_WORKSPACE_VIEWS[id] },
  })),
  agyView,
  claudeCodeView,
  codingAgentView,
  gitView,
  chromeView,
  {
    id: PROJECT_CAPABILITY_ID,
    icon: FolderKanban,
    layout: { web: ProjectWorkspace, app: ProjectWorkspace },
  },
];
