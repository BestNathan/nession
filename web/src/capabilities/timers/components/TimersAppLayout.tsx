import type { WorkspaceAppViewProps } from '@/app/workspace/workspaceContext';
import { TimersWorkspace } from './TimersWorkspace';

export function TimersAppLayout({ ctx, depth }: WorkspaceAppViewProps) {
  return (
    <div data-testid="timers-app-scroll">
      <TimersWorkspace ctx={ctx} depth={depth} />
    </div>
  );
}
