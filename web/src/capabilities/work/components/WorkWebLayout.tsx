import type { WorkspaceContext } from '@/app/workspace/workspaceContext';
import { WorkWorkspace } from './WorkWorkspace';

/** Web layout entry: host `WorkspaceScrollRegion` owns the single scrollport. */
export function WorkWebLayout({ ctx }: { ctx: WorkspaceContext }) {
  return <WorkWorkspace ctx={ctx} />;
}
