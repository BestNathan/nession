import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { filesReferenceContribution, type FileOps } from '@/capabilities/files';
import { claudeCodeReferenceContribution, CLAUDE_CODE_ID } from '@/capabilities/claude-code';
import {
  isAllowedExternalUrl,
  ReferencePresentationController,
  TerminalReferenceEngine,
  TerminalReferenceRegistry,
  urlReferenceContribution,
  type ReferenceExperience,
  type ReferenceOccurrence,
  type ReferenceScope,
  type ReferenceWorkspaceTarget,
  type TerminalReferenceContribution,
} from '@/product/terminal/reference';
import type { TerminalController } from '@/platform/terminal-runtime/controller/TerminalController';
import type { CapabilityId } from '@/product/capability';
import type { Agent, Session } from '@/types';
import type { CapabilityFocus } from './workspaceContext';

export interface TerminalReferenceRuntime {
  readonly engine: TerminalReferenceEngine;
  readonly presentation: ReferencePresentationController;
  readonly experience: ReferenceExperience;
  readonly bindController: (controller: TerminalController | null) => void;
  readonly locateOccurrence: (occurrence: ReferenceOccurrence) => boolean;
  readonly openWorkspace: (target: ReferenceWorkspaceTarget) => void;
  readonly openExternalUrl: (url: string) => void;
}

export interface UseTerminalReferenceRuntimeOptions {
  readonly session: Session | null;
  readonly agent: Agent | undefined;
  readonly fileOps: FileOps | null;
  readonly workspaceRoot?: string;
  readonly experience: ReferenceExperience;
  readonly capabilityStates?: Readonly<Record<string, 'unavailable' | 'available' | 'relevant' | 'active'>>;
  readonly extraContributions?: readonly TerminalReferenceContribution[];
  readonly onOpenWorkspaceFocus: (focus: CapabilityFocus) => void;
  readonly onOpenExternalUrl?: (url: string) => void;
}

interface RuntimeInstance {
  readonly key: string;
  readonly engine: TerminalReferenceEngine;
  readonly presentation: ReferencePresentationController;
}

function buildScope(session: Session | null, agent: Agent | undefined): ReferenceScope {
  const sessionId = session?.session_id ?? '';
  return {
    sessionId,
    instanceId: session?.instance_id ?? sessionId,
    agentId: agent?.agent_id ?? session?.agent_id ?? '',
    sourceId: sessionId ? `session:${sessionId}` : undefined,
    contextRevision: 1,
  };
}

function buildServices(
  fileOps: FileOps | null,
  workspaceRoot: string | undefined,
): Readonly<Record<string, unknown>> {
  return {
    ...(fileOps ? { fileOps } : {}),
    ...(workspaceRoot ? { workspaceRoot } : {}),
  };
}

function createRuntimeInstance(params: {
  key: string;
  scope: ReferenceScope;
  registry: TerminalReferenceRegistry;
  fileOps: FileOps | null;
  workspaceRoot?: string;
  capabilityStates?: Readonly<Record<string, 'unavailable' | 'available' | 'relevant' | 'active'>>;
}): RuntimeInstance {
  const { key, scope, registry, fileOps, workspaceRoot, capabilityStates } = params;
  const engine = new TerminalReferenceEngine({
    scope,
    registry,
    services: buildServices(fileOps, workspaceRoot),
    capabilityStates: {
      ...(fileOps ? {} : { files: 'unavailable' as const }),
      ...(capabilityStates ?? {}),
    },
  });
  return { key, engine, presentation: new ReferencePresentationController(engine.store) };
}

function disposeRuntime(instance: RuntimeInstance | null): void {
  instance?.presentation.dispose();
  instance?.engine.dispose();
}

/**
 * Composes the single Session-scoped Terminal Reference runtime shared by
 * Web Hover Popover and Web/App Capsule `+ -> References` Peek (#4877).
 */
export function useTerminalReferenceRuntime(
  options: UseTerminalReferenceRuntimeOptions,
): TerminalReferenceRuntime | null {
  const {
    session,
    agent,
    fileOps,
    workspaceRoot,
    experience,
    capabilityStates,
    extraContributions,
    onOpenWorkspaceFocus,
    onOpenExternalUrl,
  } = options;
  const controllerRef = useRef<TerminalController | null>(null);
  const registry = useMemo(() => {
    const reg = new TerminalReferenceRegistry();
    reg.register(filesReferenceContribution);
    reg.register(urlReferenceContribution);
    reg.register(claudeCodeReferenceContribution);
    extraContributions?.forEach((extra) => reg.register(extra));
    return reg;
  }, [extraContributions]);

  const scope = useMemo(() => buildScope(session, agent), [agent, session]);
  const identityKey = session?.session_id
    ? `${session.session_id}:${session.instance_id ?? session.session_id}:${agent?.agent_id ?? session.agent_id}`
    : null;

  const [instance, setInstance] = useState<RuntimeInstance | null>(() =>
    identityKey ? createRuntimeInstance({ key: identityKey, scope, registry, fileOps, workspaceRoot, capabilityStates }) : null,
  );
  const activeInstance = instance && instance.key === identityKey ? instance : null;
  const latestRef = useRef({ scope, fileOps, workspaceRoot, capabilityStates, registry });
  latestRef.current = { scope, fileOps, workspaceRoot, capabilityStates, registry };

  useEffect(() => {
    if (!identityKey) {
      setInstance((prev) => { disposeRuntime(prev); return null; });
      return;
    }
    setInstance((prev) => {
      if (prev && prev.key === identityKey) { return prev; }
      disposeRuntime(prev);
      const cur = latestRef.current;
      return createRuntimeInstance({
        key: identityKey,
        scope: cur.scope,
        registry: cur.registry,
        fileOps: cur.fileOps,
        workspaceRoot: cur.workspaceRoot,
        capabilityStates: cur.capabilityStates,
      });
    });
  }, [identityKey, registry]);

  useEffect(() => {
    if (!activeInstance) { return; }
    activeInstance.engine.updateContext({
      scope,
      services: buildServices(fileOps, workspaceRoot),
      capabilityStates: {
        ...(fileOps ? {} : { files: 'unavailable' as const }),
        ...(capabilityStates?.[CLAUDE_CODE_ID] === 'unavailable' ? { [CLAUDE_CODE_ID]: 'unavailable' as const } : {}),
        ...(capabilityStates ?? {}),
      },
    });
  }, [activeInstance, capabilityStates, fileOps, scope, workspaceRoot]);

  const activeRef = useRef<RuntimeInstance | null>(activeInstance);
  activeRef.current = activeInstance;
  useEffect(() => () => disposeRuntime(activeRef.current), []);

  const bindController = useCallback((controller: TerminalController | null) => { controllerRef.current = controller; }, []);
  const locateOccurrence = useCallback((occurrence: ReferenceOccurrence): boolean => {
    const observer = controllerRef.current?.contentObserver;
    if (!observer || !occurrence.locatable) { return false; }
    const ok = observer.locateOccurrence(occurrence.span.buffer, occurrence.span.generation, occurrence.span.startBufferLine);
    if (ok) { activeInstance?.presentation.dismiss(); }
    return ok;
  }, [activeInstance]);
  const openWorkspace = useCallback((target: ReferenceWorkspaceTarget) => {
    activeInstance?.presentation.dismiss();
    onOpenWorkspaceFocus({
      capabilityId: target.capabilityId as CapabilityId,
      ...(target.resourceId !== undefined ? { resourceId: target.resourceId } : {}),
      ...(target.entryKind !== undefined ? { entryKind: target.entryKind } : {}),
      ...(target.line !== undefined ? { line: target.line } : {}),
      ...(target.column !== undefined ? { column: target.column } : {}),
      ...(target.resolved === true ? { resolved: true } : {}),
    });
  }, [activeInstance, onOpenWorkspaceFocus]);
  const openExternalUrl = useCallback((url: string) => {
    if (!isAllowedExternalUrl(url)) { return; }
    if (onOpenExternalUrl) { onOpenExternalUrl(url); return; }
    window.open(url, '_blank', 'noopener,noreferrer');
  }, [onOpenExternalUrl]);

  return useMemo(() => (activeInstance ? {
    engine: activeInstance.engine,
    presentation: activeInstance.presentation,
    experience,
    bindController,
    locateOccurrence,
    openWorkspace,
    openExternalUrl,
  } : null), [activeInstance, bindController, experience, locateOccurrence, openExternalUrl, openWorkspace]);
}
