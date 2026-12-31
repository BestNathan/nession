import { describe, expect, it } from 'vitest';
import { render } from '@testing-library/react';
import { WorkspaceMasterDetail } from '@/app/workspace/layout/workspaceLayout';

describe('WorkspaceMasterDetail flex-scroll ownership (#5831)', () => {
  it('keeps an unbroken flex min-h-0 flex-col overflow-hidden chain across root, grid, navigation, and content', () => {
    const { container } = render(
      <WorkspaceMasterDetail navigation={<div>Nav</div>}>
        <div>Content</div>
      </WorkspaceMasterDetail>,
    );

    const root = container.querySelector('[data-workspace-layout="master-detail"]');
    const grid = root?.firstElementChild;
    const nav = container.querySelector('[data-workspace-layout-part="navigation"]');
    const content = container.querySelector('[data-workspace-layout-part="content"]');

    expect(root).not.toBeNull();
    expect(root).toHaveClass('flex', 'h-full', 'min-h-0', 'flex-1', 'flex-col', 'overflow-hidden');
    expect(grid).toHaveClass('grid', 'min-h-0', 'flex-1', 'overflow-hidden');
    expect(nav).toHaveClass('flex', 'min-h-0', 'flex-col', 'overflow-hidden');
    expect(content).toHaveClass('flex', 'min-h-0', 'flex-col', 'overflow-hidden');
  });
});
