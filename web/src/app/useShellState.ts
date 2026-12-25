import { useCallback, useMemo, useState } from 'react';
import { useAtomValue } from 'jotai';
import { useDashboard } from '@/app/useDashboard';
import { useAttachFlow } from '@/app/useAttachFlow';
import { useDeepLink } from '@/app/useDeepLink';
import { useMobileNav } from '@/app/useMobileNav';
import { useSessionRuntime } from '@/product/terminal/hooks/useSessionRuntime';
import { useWebSocket } from '@/shared/hooks/useWebSocket';
import { relayServerHandle } from '@/platform/attach/relayServerConnection';
import { attachDialogIntentAtom, sessionIdAtom } from '@/product/session/state';
import { terminalServerApi } from '@/product/terminal';
import type { Surface } from '@/app/patterns/SessionHeader';
import type { CapabilityId } from '@/product/capability';
import type { Session } from '@/types';
import { useOpenWorktreeSession } from '@/app/useOpenWorktreeSession';
import { useAttachSettingsPersistence, useAgentSelection, useProjectSelection } from '@/app/useShellSelections';
import { useSelectedSession } from '@/app/useSelectedSession';
import { sessionFromCreateAck } from '@/product/session/model/sessionFromCreateAck';

/**
 * Make the Session a create ACK names current (#1430), without waiting for the
 * sessions projection to echo the id back — `sessionFromCreateAck` carries the
 * why. The optimistic insert is what `selectedSession` resolves against until
 * the server's own row arrives with the same id.
 */
function createdSessionSelection(
  sessionId: string | undefined,
  insertSession: (session: Session) => void,
  select: (session: Session) => void,
): void {
  if (!sessionId) {
    return;
  }
  const created = sessionFromCreateAck(sessionId);
  insertSession(created);
  select(created);
}

/**
 * The two ways a Session can become current.
 *
 * `restore` is a navigation (deep link, confirmed attach) and returns to the
 * Terminal. `sync` only keeps the shell's selection in step with a Sessions
 * projection push — a foreground command, an attached-client count, another
 * Session appearing — so it must leave the user's surface alone: restoring the
 * same selection is not a route change.
 */
function useSessionSelectionCommands(commands: {
  setSelectedId: (sessionId: string) => void;
  setSurface: (surface: Surface) => void;
  setTool: (tool: CapabilityId) => void;
  openDetail: () => void;
  clearProject: () => void;
  clearAgent: () => void;
}) {
  const { setSelectedId, setSurface, setTool, openDetail, clearProject, clearAgent } = commands;
  const restore = useCallback((s: Session) => {
    clearProject();
    clearAgent();
    setSelectedId(s.session_id);
    setSurface('terminal');
    setTool('files');
    openDetail();
  }, [clearAgent, clearProject, openDetail, setSelectedId, setSurface, setTool]);
  const sync = useCallback((s: Session) => {
    setSelectedId(s.session_id);
    openDetail();
  }, [openDetail, setSelectedId]);
  return { restore, sync };
}

function useSiblingDestinations() {
  const {
    selectedProjectId,
    selectProject: rawSelectProject,
    closeProject: handleCloseProject,
  } = useProjectSelection();
  const {
    selectedAgentId,
    selectAgent: rawSelectAgent,
    closeAgent: handleCloseAgent,
  } = useAgentSelection();
  const handleSelectProject = useCallback(
    (projectId: string) => {
      handleCloseAgent();
      rawSelectProject(projectId);
    },
    [handleCloseAgent, rawSelectProject],
  );
  const handleSelectAgent = useCallback(
    (agentId: string) => {
      handleCloseProject();
      rawSelectAgent(agentId);
    },
    [handleCloseProject, rawSelectAgent],
  );
  return {
    selectedProjectId,
    selectedAgentId,
    handleSelectProject,
    handleCloseProject,
    handleSelectAgent,
    handleCloseAgent,
  };
}

export function useShellState() {
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const { isWide, showList, showDetail, openDetail, openList } =
    useMobileNav(selectedId);
  // The sidebar/global lists read periodically only while their surface is
  // actually displayed (#4602 §2); a hidden list stays dirty until shown.
  // The shell's global lists always have a visible consumer: the sidebar column
  // on wide, the list pane on narrow, and — while a Session is open — the
  // Terminal header and Project chip, which derive from the Session/Project
  // lists even when the list pane itself is hidden. `showList` is only the
  // mobile-pane flag, so gating on it (or on pane visibility) starves those
  // consumers (#4602). Hidden *capability* views pause via their own `active`.
  const data = useDashboard(undefined, true);
  const {
    agents,
    sessions,
    staleAgents,
    sessionToKill,
    handleSessionKilled,
  } = data;
  const clientSessionId = useAtomValue(sessionIdAtom);
  const wsService = useWebSocket();
  // The runtime takes a narrow relay handle, never the transport itself.
  const serverConnection = useMemo(() => relayServerHandle(wsService, terminalServerApi), [wsService]);
  const { fileOps } = useSessionRuntime({ serverConnection });
  const {
    attachDialogSession,
    requestAttach,
    confirmAttach,
    cancelAttach,
    openAttachSettings,
  } = useAttachFlow();
  const attachDialogIntent = useAtomValue(attachDialogIntentAtom);

  const {
    selectedProjectId,
    selectedAgentId,
    handleSelectProject,
    handleCloseProject,
    handleSelectAgent,
    handleCloseAgent,
  } = useSiblingDestinations();
  const [surface, setSurface] = useState<Surface>('terminal');
  const [tool, setTool] = useState<CapabilityId>('files');

  const { selectedSession, selectedAgent, domain } = useSelectedSession({
    sessions,
    agents,
    selectedId,
    staleAgents,
    clientSessionId,
  });

  const onKilled = useCallback(() => {
    if (sessionToKill?.session_id === selectedId) {
      setSelectedId(null);
    }
    handleSessionKilled();
  }, [sessionToKill, handleSessionKilled, selectedId]);

  const handleSelect = useCallback((s: Session) => {
    setSelectedId(s.session_id);
    handleCloseProject();
    handleCloseAgent();
    setSurface('terminal');
    setTool('files');
    openDetail();
    requestAttach(s);
  }, [handleCloseAgent, handleCloseProject, openDetail, requestAttach]);

  const selectSessionInWorkspace = useCallback((s: Session) => {
    setSelectedId(s.session_id);
    setSurface('workspace');
    setTool('git');
    openDetail();
  }, [openDetail]);

  const handleOpenWorktreeSession = useOpenWorktreeSession({
    agentId: selectedAgent?.agent_id,
    selectSessionInWorkspace,
  });

  const { restore: onRestoreSession, sync: syncSelectedSession } =
    useSessionSelectionCommands({
      setSelectedId,
      setSurface,
      setTool,
      openDetail,
      clearProject: handleCloseProject,
      clearAgent: handleCloseAgent,
    });

  /** Settings Save: persist the profile only — never attach or reconnect. */
  const saveAttachSettings = useAttachSettingsPersistence(cancelAttach);

  /** Create ACK → current Session, without a wait on the sessions projection. */
  const selectCreatedSession = useCallback(
    (sessionId: string | undefined) =>
      createdSessionSelection(sessionId, data.insertSession, handleSelect),
    [data, handleSelect],
  );

  const { isRestoringDeepLink } = useDeepLink({
    sessions,
    sessionsLoaded: data.sessionsLoaded,
    loadingSessions: data.loadingSessions,
    confirmAttach,
    onRestoreSession,
    onSyncSessionSelection: syncSelectedSession,
    requestAttach,
  });

  return {
    serverScope: wsService.getUrl?.(), data, selectedId, selectedProjectId, selectedAgentId,
    surface, tool, selectedSession, selectedAgent, domain, fileOps, clientSessionId,
    attachDialogSession, attachDialogIntent, requestAttach, confirmAttach, cancelAttach,
    openAttachSettings, saveAttachSettings, onKilled, handleSelect, handleSelectProject,
    handleCloseProject, handleSelectAgent, handleCloseAgent, selectCreatedSession,
    handleOpenWorktreeSession, setSurface, setTool, isRestoringDeepLink, isWide,
    showList, showDetail, openList, openDetail,
  };
}
