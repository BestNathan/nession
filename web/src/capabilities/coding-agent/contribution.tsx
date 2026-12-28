import { MessageSquareCode } from 'lucide-react';
import type { WorkspaceViewBinding } from '@/app/workspace/workspaceContext';
import { CODING_AGENT_CAPABILITY_ID } from './identity';
import { NativeCodingAgentWorkspace } from './components/NativeCodingAgentWorkspace';

export const codingAgentView: WorkspaceViewBinding = {
  id: CODING_AGENT_CAPABILITY_ID,
  icon: MessageSquareCode,
  layout: {
    web: ({ ctx }) => <NativeCodingAgentWorkspace ctx={ctx} />,
    app: ({ ctx, depth }) => <NativeCodingAgentWorkspace ctx={ctx} depth={depth} />,
  },
  appScroll: 'bounded',
};
