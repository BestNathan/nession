import type { WorkspaceAppViewProps } from '@/app/workspace/workspaceContext';
import { WorkersWorkspace } from './WorkersWorkspace';

export function WorkersAppLayout({ ctx, depth }: WorkspaceAppViewProps) {
  return (
    <div data-testid="workers-app-scroll">
      <WorkersWorkspace ctx={ctx} depth={depth} />
    </div>
  );
}
