import { useCallback, useEffect, useRef, useState } from 'react';
import type { AgyStatusResponse } from '@/generated/protocol/agy/status/v1';
import type { AgyConversationsResponse } from '@/generated/protocol/agy/conversations/v1';
import type { AgyMessagesResponse } from '@/generated/protocol/agy/messages/v1';
import type { AgyTranscriptsResponse } from '@/generated/protocol/agy/transcripts/v1';
import type { AgyTranscriptRecordsResponse } from '@/generated/protocol/agy/transcript-records/v1';
import type { AgyArtifactsResponse } from '@/generated/protocol/agy/artifacts/v1';
import type { AgyArtifactReadResponse } from '@/generated/protocol/agy/artifact-read/v1';
import { agyApi } from '../AgyPlugin';

export interface AgyWorkspaceState {
  status: AgyStatusResponse | null;
  conversations: AgyConversationsResponse | null;
  selectedConvId: string | null;
  setSelectedConvId: (id: string | null) => void;
  messages: AgyMessagesResponse | null;
  transcripts: AgyTranscriptsResponse | null;
  selectedResourceId: string | null;
  setSelectedResourceId: (id: string | null) => void;
  rawPage: AgyTranscriptRecordsResponse | null;
  expandedChunks: Record<string, string>;
  artifacts: AgyArtifactsResponse | null;
  artifactPreview: AgyArtifactReadResponse | null;
  loadError: string | null;
  reloadOverview: () => void;
  reloadConversation: (conversationId: string) => void;
  reloadRawPage: (resourceId: string) => void;
  loadChunk: (recordRef: string) => void;
  readArtifact: (artifactId: string) => void;
}

interface DetailArgs {
  agentId: string | undefined;
  sessionId: string | undefined;
  selectedConvId: string | null;
  sessionGenRef: React.MutableRefObject<number>;
}

function useAgyRawReader(args: DetailArgs & { selectedResourceId: string | null }) {
  const { agentId, sessionId, selectedConvId, selectedResourceId, sessionGenRef } = args;
  const [rawPage, setRawPage] = useState<AgyTranscriptRecordsResponse | null>(null);
  const [expandedChunks, setExpandedChunks] = useState<Record<string, string>>({});

  const resetRaw = useCallback(() => {
    setRawPage(null);
    setExpandedChunks({});
  }, []);

  const reloadRawPage = useCallback(
    (resourceId: string) => {
      if (!agentId || !sessionId || !selectedConvId) {
        return;
      }
      const gen = sessionGenRef.current;
      void agyApi
        .transcriptRecords({ agent_id: agentId, session_id: sessionId, conversation_id: selectedConvId, resource_id: resourceId, limit: 50 })
        .then((reply) => {
          if (sessionGenRef.current === gen) {
            setRawPage(reply);
          }
        })
        .catch(() => undefined);
    },
    [agentId, sessionId, selectedConvId, sessionGenRef],
  );

  useEffect(() => {
    if (selectedResourceId) {
      reloadRawPage(selectedResourceId);
    }
  }, [selectedResourceId, reloadRawPage]);

  const loadChunk = useCallback(
    (recordRef: string) => {
      if (!agentId || !sessionId || !selectedConvId || !selectedResourceId) {
        return;
      }
      const gen = sessionGenRef.current;
      void agyApi
        .transcriptRecord({ agent_id: agentId, session_id: sessionId, conversation_id: selectedConvId, resource_id: selectedResourceId, record_ref: recordRef, byte_offset: 0, max_bytes: 16384 })
        .then((reply) => {
          if (sessionGenRef.current === gen && reply.chunk !== undefined && reply.chunk !== null) {
            setExpandedChunks((prev) => ({ ...prev, [recordRef]: reply.chunk ?? '' }));
          }
        });
    },
    [agentId, sessionId, selectedConvId, selectedResourceId, sessionGenRef],
  );

  return { rawPage, expandedChunks, resetRaw, reloadRawPage, loadChunk };
}

function useAgyConversationDetail(args: DetailArgs & { setLoadError: (err: string | null) => void }) {
  const { agentId, sessionId, selectedConvId, sessionGenRef, setLoadError } = args;
  const [messages, setMessages] = useState<AgyMessagesResponse | null>(null);
  const [transcripts, setTranscripts] = useState<AgyTranscriptsResponse | null>(null);
  const [selectedResourceId, setSelectedResourceId] = useState<string | null>(null);
  const [artifacts, setArtifacts] = useState<AgyArtifactsResponse | null>(null);
  const [artifactPreview, setArtifactPreview] = useState<AgyArtifactReadResponse | null>(null);
  const raw = useAgyRawReader({ agentId, sessionId, selectedConvId, selectedResourceId, sessionGenRef });
  const { resetRaw } = raw;

  const resetDetail = useCallback(() => {
    setMessages(null);
    setTranscripts(null);
    setSelectedResourceId(null);
    setArtifacts(null);
    setArtifactPreview(null);
    resetRaw();
  }, [resetRaw]);

  const reloadConversation = useCallback(
    (conversationId: string) => {
      if (!agentId || !sessionId) {
        return;
      }
      const gen = sessionGenRef.current;
      resetDetail();
      void Promise.all([
        agyApi.messages({ agent_id: agentId, session_id: sessionId, conversation_id: conversationId, limit: 50 }),
        agyApi.transcripts({ agent_id: agentId, session_id: sessionId, conversation_id: conversationId }),
        agyApi.artifacts({ agent_id: agentId, session_id: sessionId, conversation_id: conversationId, limit: 50 }),
      ])
        .then(([msgReply, trReply, artReply]) => {
          if (sessionGenRef.current !== gen) {
            return;
          }
          setMessages(msgReply);
          setTranscripts(trReply);
          setArtifacts(artReply);
          setSelectedResourceId(trReply.items[0]?.resource_id ?? null);
        })
        .catch((err: unknown) => {
          if (sessionGenRef.current === gen) {
            setLoadError(err instanceof Error ? err.message : 'Failed to load conversation');
          }
        });
    },
    [agentId, sessionId, sessionGenRef, resetDetail, setLoadError],
  );

  useEffect(() => {
    if (selectedConvId) {
      reloadConversation(selectedConvId);
    }
  }, [selectedConvId, reloadConversation]);

  const readArtifact = useCallback(
    (artifactId: string) => {
      if (!agentId || !sessionId || !selectedConvId) {
        return;
      }
      const gen = sessionGenRef.current;
      void agyApi
        .artifactRead({ agent_id: agentId, session_id: sessionId, conversation_id: selectedConvId, artifact_id: artifactId, byte_offset: 0, max_bytes: 32768 })
        .then((reply) => {
          if (sessionGenRef.current === gen) {
            setArtifactPreview(reply);
          }
        });
    },
    [agentId, sessionId, selectedConvId, sessionGenRef],
  );

  return { messages, transcripts, selectedResourceId, setSelectedResourceId, artifacts, artifactPreview, resetDetail, reloadConversation, readArtifact, ...raw };
}

export function useAgyWorkspace(
  agentId: string | undefined,
  sessionId: string | undefined,
): AgyWorkspaceState {
  const [status, setStatus] = useState<AgyStatusResponse | null>(null);
  const [conversations, setConversations] = useState<AgyConversationsResponse | null>(null);
  const [selectedConvId, setSelectedConvId] = useState<string | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const sessionGenRef = useRef(0);

  const detail = useAgyConversationDetail({ agentId, sessionId, selectedConvId, sessionGenRef, setLoadError });
  const { resetDetail } = detail;

  const reloadOverview = useCallback(() => {
    const gen = ++sessionGenRef.current;
    setStatus(null);
    setConversations(null);
    setSelectedConvId(null);
    setLoadError(null);
    resetDetail();
    if (!agentId || !sessionId) {
      return;
    }
    void Promise.all([
      agyApi.status({ agent_id: agentId, session_id: sessionId }),
      agyApi.conversations({ agent_id: agentId, session_id: sessionId, limit: 50 }),
    ])
      .then(([statusReply, convsReply]) => {
        if (sessionGenRef.current !== gen) {
          return;
        }
        setStatus(statusReply);
        setConversations(convsReply);
        const boundId = statusReply.binding?.state === 'bound' ? statusReply.binding.binding.conversation_id : null;
        const firstComplete = convsReply.items.find((c) => c.id_complete)?.conversation_id ?? null;
        setSelectedConvId(boundId ?? firstComplete);
      })
      .catch((err: unknown) => {
        if (sessionGenRef.current === gen) {
          setLoadError(err instanceof Error ? err.message : 'Unable to reach AGY capability');
        }
      });
  }, [agentId, sessionId, resetDetail]);

  useEffect(() => {
    reloadOverview();
  }, [reloadOverview]);

  return { status, conversations, selectedConvId, setSelectedConvId, loadError, reloadOverview, ...detail };
}
