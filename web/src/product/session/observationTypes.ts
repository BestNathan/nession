import type { SessionCaptureImage, SessionCaptureResponse } from '@/generated/protocol/core/agent-session-capture/v1'
import type { SessionInfo, SessionMetadataAvailability } from '@/generated/protocol/core/agent-session-list/v1'

export type SessionInventoryItem = Pick<SessionInfo, 'name' | 'window_count' | 'attached_clients' | 'foreground_command' | 'instance_id'> & {
  session_id: string
  project_id?: string | null
  metadata: SessionMetadataAvailability
}
export type SessionSnapshot = Omit<SessionCaptureResponse, 'image'> & {
  agent_id: string
  image?: Omit<SessionCaptureImage, 'png_b64'> | null
}
