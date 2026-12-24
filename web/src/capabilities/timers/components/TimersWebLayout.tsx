import type { WorkspaceContext } from '@/app/workspace/workspaceContext';
import { TimersWorkspace } from './TimersWorkspace';

/** Web layout entry: host `WorkspaceScrollRegion` owns the single scrollport. */
export function TimersWebLayout({ ctx }: { ctx: WorkspaceContext }) {
  return <TimersWorkspace ctx={ctx} />;
}
