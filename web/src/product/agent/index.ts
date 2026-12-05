import { AgentsPlugin } from './AgentsPlugin';
import { AgentDirectoryPlugin } from './AgentDirectoryPlugin';
export { AgentsPlugin } from './AgentsPlugin';
export { AgentDirectoryError, AgentDirectoryPlugin } from './AgentDirectoryPlugin';
export type { AgentDirectoryListing } from './AgentDirectoryPlugin';
export type { AgentDeleteResponse, AgentRenameResponse, AgentsListResponse } from './types';

/** App-level singleton — one agents binding per WebSocketService lifetime. */
export const agentsApi = new AgentsPlugin();

/** Agent directory navigation binding, shared by every consumer (#4869). */
export const agentDirectoryApi = new AgentDirectoryPlugin();
