import type { WorkspaceAppViewProps } from '@/app/workspace/workspaceContext';
import { WorkWorkspace } from './WorkWorkspace';

export function WorkAppLayout({ ctx, depth }: WorkspaceAppViewProps) {
  return (
    <div data-testid="work-app-scroll">
      <WorkWorkspace ctx={ctx} depth={depth} />
    </div>
  );
}
