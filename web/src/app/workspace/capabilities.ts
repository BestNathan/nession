import {
  CapabilityRegistry,
  type CapabilityContext,
  type CapabilityDefinition,
  type CapabilityResolution,
  type CapabilityId,
  type CapabilityScope,
} from '@/product/capability';
import {
  AGY_ID,
  AGY_SHORT_TITLE,
  AGY_TITLE,
  resolveAgyState,
} from '@/capabilities/agy';
import {
  CLAUDE_CODE_ID,
  CLAUDE_CODE_SHORT_TITLE,
  CLAUDE_CODE_TITLE,
  resolveClaudeCodeState,
} from '@/capabilities/claude-code';
import { GIT_ID, GIT_TITLE, resolveGitState } from '@/capabilities/git';
import {
  TERMINAL_KEYS_ID,
  TERMINAL_KEYS_SHORT_TITLE,
  TERMINAL_KEYS_TITLE,
  resolveTerminalKeysState,
} from '@/product/terminal/terminalKeys';
import {
  QUICK_COMMANDS_ID,
  QUICK_COMMANDS_SHORT_TITLE,
  QUICK_COMMANDS_TITLE,
  resolveQuickCommandsState,
} from '@/product/terminal/quickCommands/quickCommands';
import {
  TERMINAL_REFERENCES_ID,
  TERMINAL_REFERENCES_SHORT_TITLE,
  TERMINAL_REFERENCES_TITLE,
  resolveTerminalReferencesState,
} from '@/product/terminal/terminalReferences';
import { PROJECT_CAPABILITY_ID, PROJECT_CAPABILITY_TITLE, resolveProjectCapabilityState } from '@/capabilities/project';
import { CHROME_CAPABILITY_ID, CHROME_TITLE, resolveChromeState } from '@/capabilities/chrome';
import {
  CODING_AGENT_CAPABILITY_ID,
  CODING_AGENT_SHORT_TITLE,
  CODING_AGENT_TITLE,
  resolveCodingAgentState,
} from '@/capabilities/coding-agent';
import { SANDBOX_CAPABILITY_ID, SANDBOX_TITLE } from '@/capabilities/sandbox';
import { TIMERS_CAPABILITY_ID, TIMERS_TITLE } from '@/capabilities/timers';
import { WORK_CAPABILITY_ID, WORK_TITLE } from '@/capabilities/work';
import { WORKERS_CAPABILITY_ID, WORKERS_TITLE } from '@/capabilities/workers';
import {
  AI_RESOURCES_CAPABILITY_ID,
  AI_RESOURCES_TITLE,
  resolveAiResourcesState,
} from '@/capabilities/ai-resources';
import type { WorkspaceContext } from './workspaceContext';

export function workspaceCapabilityContext(ctx: WorkspaceContext): CapabilityContext {
  return {
    sessionId: ctx.session?.session_id,
    locationId: ctx.agent?.agent_id ?? ctx.session?.agent_id,
    surface: 'workspace',
    // Context sense reads the device (#1347 SC-37): Terminal Keys exists where
    // there is no physical keyboard, and only the composer knows which
    // experience is asking.
    experience: ctx.experience,
    facts: ctx.facts,
  };
}

function resolveScope(
  context: CapabilityContext,
  workspaceContext: WorkspaceContext,
): CapabilityScope {
  return {
    workspaceId: context.workspaceId,
    locationId:
      context.locationId ?? workspaceContext.agent?.agent_id ?? workspaceContext.session?.agent_id,
    sessionId: context.sessionId ?? workspaceContext.session?.session_id,
  };
}

/**
 * The Workspace's own capabilities.
 *
 * Each one states what it is and when it is available; none of them states where
 * it appears. Direct chrome, disclosure and absence are decided downstream by the
 * presence policy and the presentation model, so a capability cannot buy itself a
 * slot by being registered.
 */
interface WorkspaceCapabilityProvider {
  id: CapabilityId;
  title: string;
  shortTitle?: string;
  /** Whether the environment can offer this capability at all. */
  available: (ctx: WorkspaceContext) => boolean;
}

/**
 * In registration order. The order is a deterministic tie-break between equally
 * present capabilities — it is not priority, and it grants nothing.
 */
const WORKSPACE_CAPABILITY_PROVIDERS: readonly WorkspaceCapabilityProvider[] = [
  { id: 'files', title: 'Files', available: (ctx) => ctx.fileOps !== null },
  { id: 'session', title: 'Session', available: () => true },
  { id: 'agent', title: 'Agent', available: () => true },
  { id: 'env', title: 'Environment', shortTitle: 'Env', available: () => true },
  // Sandbox exists where there is a Session and the Agent that owns it (#3124).
  // `inside`/`outside`/`unknown` is the Agent's authenticated observation,
  // read by the capability view on open; host support is Enter eligibility,
  // never containment.
  {
    id: SANDBOX_CAPABILITY_ID,
    title: SANDBOX_TITLE,
    available: (ctx) => ctx.session !== null,
  },
  {
    id: TIMERS_CAPABILITY_ID,
    title: TIMERS_TITLE,
    available: () => true,
  },
  {
    id: WORK_CAPABILITY_ID,
    title: WORK_TITLE,
    available: () => true,
  },
  {
    id: WORKERS_CAPABILITY_ID,
    title: WORKERS_TITLE,
    available: () => true,
  },
];

function providerFor(
  provider: WorkspaceCapabilityProvider,
  workspaceContext: WorkspaceContext,
): CapabilityDefinition {
  return {
    id: provider.id,
    title: provider.title,
    ...(provider.shortTitle === undefined ? {} : { shortTitle: provider.shortTitle }),
    resolve: (context) => ({
      scope: resolveScope(context, workspaceContext),
      state: provider.available(workspaceContext) ? 'available' : 'unavailable',
    }),
  };
}

/**
 * Claude Code's presence is capability knowledge, so it lives with the
 * capability (`resolveClaudeCodeState`) rather than here.
 *
 * What stays in the app layer is only the registration: the id it registers
 * under and the scope it resolves against. Every other provider in this file
 * reads its availability straight off the environment; this one is handed a
 * state derived from observed session facts, which is why it takes a different
 * shape rather than going through `providerFor`.
 */
function agyProvider(workspaceContext: WorkspaceContext): CapabilityDefinition {
  return {
    id: AGY_ID,
    title: AGY_TITLE,
    shortTitle: AGY_SHORT_TITLE,
    resolve: (context) => ({
      scope: resolveScope(context, workspaceContext),
      state: resolveAgyState(context.facts, context.sessionId),
    }),
  };
}

function claudeCodeProvider(workspaceContext: WorkspaceContext): CapabilityDefinition {
  return {
    id: CLAUDE_CODE_ID,
    title: CLAUDE_CODE_TITLE,
    shortTitle: CLAUDE_CODE_SHORT_TITLE,
    resolve: (context) => ({
      scope: resolveScope(context, workspaceContext),
      state: resolveClaudeCodeState(context.facts, context.sessionId),
    }),
  };
}

/**
 * Git's presence is likewise capability knowledge (`resolveGitState`), and
 * likewise only registration happens here. It resolves against the Session and
 * nothing else: whether that Session sits in a repository is an answer only the
 * agent can give, so presence does not pretend to know it (#750 SC4).
 */
function gitProvider(workspaceContext: WorkspaceContext): CapabilityDefinition {
  return {
    id: GIT_ID,
    title: GIT_TITLE,
    resolve: (context) => ({
      scope: resolveScope(context, workspaceContext),
      state: resolveGitState(context.sessionId),
    }),
  };
}

/**
 * Project is context-sensed from the **focused Session's persisted membership**
 * (#3082 SC-04), never from cwd, Git, Agent health or a globally selected
 * Project. Registration lives here; the state is Project-owned.
 */
function projectProvider(workspaceContext: WorkspaceContext): CapabilityDefinition {
  return {
    id: PROJECT_CAPABILITY_ID,
    title: PROJECT_CAPABILITY_TITLE,
    resolve: (context) => ({
      scope: resolveScope(context, workspaceContext),
      state: resolveProjectCapabilityState(
        workspaceContext.focusedProject,
        workspaceContext.activeCapabilityId,
      ),
    }),
  };
}

/**
 * Terminal Keys is a capability of the Terminal and nothing else (`#826` §7).
 *
 * It is registered here because this is the app's one capability registry —
 * both surfaces read it, and the `Workspace` in the name is now narrower than
 * what it holds. It appears in the capsule's `+` and nowhere in the Workspace,
 * which falls out of the machinery rather than needing a rule: the Workspace
 * filters its chrome to capabilities that have a `WorkspaceViewBinding`, and
 * this one deliberately has none.
 */
function terminalKeysProvider(workspaceContext: WorkspaceContext): CapabilityDefinition {
  return {
    id: TERMINAL_KEYS_ID,
    title: TERMINAL_KEYS_TITLE,
    shortTitle: TERMINAL_KEYS_SHORT_TITLE,
    resolve: (context) => ({
      scope: resolveScope(context, workspaceContext),
      // The whole context, not just the id: the keys are context-sensed, and
      // "there is a touch device with a Terminal" is not a fact about the
      // Session (SC-37).
      state: resolveTerminalKeysState(context),
    }),
  };
}

/**
 * Quick Commands is a Terminal-local capability too (#2710): it needs a
 * Session to send to, and nothing else. The saved-command list itself is the
 * server's and may be loading or unavailable — the Peek says so rather than
 * making the capability disappear.
 */
function quickCommandsProvider(workspaceContext: WorkspaceContext): CapabilityDefinition {
  return {
    id: QUICK_COMMANDS_ID,
    title: QUICK_COMMANDS_TITLE,
    shortTitle: QUICK_COMMANDS_SHORT_TITLE,
    resolve: (context) => ({
      scope: resolveScope(context, workspaceContext),
      state: resolveQuickCommandsState(context),
    }),
  };
}

/**
 * Chrome Workspace capability (#5310 SC-01).
 *
 * Available when the current Agent advertises a usable Chrome runtime path
 * (`chrome.list` v1), even when the instance list is empty; hidden when
 * unsupported. Remains visible while actively open so offline/replaced
 * resources render truthful recovery state instead of silently disappearing.
 */
function chromeProvider(workspaceContext: WorkspaceContext): CapabilityDefinition {
  return {
    id: CHROME_CAPABILITY_ID,
    title: CHROME_TITLE,
    resolve: (context) => ({
      scope: resolveScope(context, workspaceContext),
      state: resolveChromeState(workspaceContext.agent, workspaceContext.activeCapabilityId),
    }),
  };
}

function terminalReferencesProvider(workspaceContext: WorkspaceContext): CapabilityDefinition {
  return {
    id: TERMINAL_REFERENCES_ID,
    title: TERMINAL_REFERENCES_TITLE,
    shortTitle: TERMINAL_REFERENCES_SHORT_TITLE,
    resolve: (context) => ({
      scope: resolveScope(context, workspaceContext),
      state: resolveTerminalReferencesState(context.sessionId),
    }),
  };
}

/**
 * Native Coding Agent Workspace capability (#5711).
 *
 * Emerges only when the owning Agent advertises the unified P0 protocol
 * (`agent.coding-agent.status` v2), keeping unsupported hosts quiet. Remains
 * visible while already open so unsupported/offline states render truthfully.
 */
function codingAgentProvider(workspaceContext: WorkspaceContext): CapabilityDefinition {
  return {
    id: CODING_AGENT_CAPABILITY_ID,
    title: CODING_AGENT_TITLE,
    shortTitle: CODING_AGENT_SHORT_TITLE,
    resolve: (context) => ({
      scope: resolveScope(context, workspaceContext),
      state: resolveCodingAgentState(
        workspaceContext.agent,
        workspaceContext.session,
        context.facts,
        workspaceContext.activeCapabilityId,
      ),
    }),
  };
}

function aiResourcesProvider(workspaceContext: WorkspaceContext): CapabilityDefinition {
  return {
    id: AI_RESOURCES_CAPABILITY_ID,
    title: AI_RESOURCES_TITLE,
    resolve: (context) => ({
      scope: resolveScope(context, workspaceContext),
      state: resolveAiResourcesState(
        workspaceContext.agent,
        workspaceContext.session,
        workspaceContext.activeCapabilityId,
      ),
    }),
  };
}

/**
 * Shipping capability registry: every capability the app can show, registered
 * once, none of them through a compatibility path.
 */
export function createWorkspaceCapabilityRegistry(
  workspaceContext: WorkspaceContext,
): CapabilityRegistry {
  const registry = new CapabilityRegistry();

  for (const provider of WORKSPACE_CAPABILITY_PROVIDERS) {
    registry.register(providerFor(provider, workspaceContext));
  }
  registry.register(agyProvider(workspaceContext));
  registry.register(claudeCodeProvider(workspaceContext));
  registry.register(codingAgentProvider(workspaceContext));
  registry.register(gitProvider(workspaceContext));
  registry.register(terminalKeysProvider(workspaceContext));
  registry.register(projectProvider(workspaceContext));
  registry.register(quickCommandsProvider(workspaceContext));
  registry.register(terminalReferencesProvider(workspaceContext));
  registry.register(chromeProvider(workspaceContext));
  registry.register(aiResourcesProvider(workspaceContext));

  return registry;
}

export function resolveWorkspaceCapabilities(
  workspaceContext: WorkspaceContext,
): CapabilityResolution {
  return createWorkspaceCapabilityRegistry(workspaceContext).resolveAll(
    workspaceCapabilityContext(workspaceContext),
  );
}
