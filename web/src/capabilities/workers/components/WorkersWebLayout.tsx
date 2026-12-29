import type { WorkspaceContext } from '@/app/workspace/workspaceContext';
import { WorkersWorkspace } from './WorkersWorkspace';

/** Web layout entry: host `WorkspaceScrollRegion` owns the single scrollport. */
export function WorkersWebLayout({ ctx }: { ctx: WorkspaceContext }) {
  return <WorkersWorkspace ctx={ctx} />;
}
