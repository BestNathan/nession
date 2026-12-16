import { render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { describe, expect, it, vi } from 'vitest';
import { SessionDrawer } from '@/app/SessionDrawer';

vi.mock('@/product/session/patterns/SessionList', () => ({
  SessionList: () => <div data-testid="mock-session-list" />,
}));

describe('SessionDrawer', () => {
  it('renders the sessions list when open', () => {
    render(<SessionDrawer open onClose={vi.fn()} sidebar={<div data-testid="mock-sidebar" />} />);
    expect(screen.getByTestId('session-drawer')).toBeInTheDocument();
    expect(screen.getByTestId('mock-sidebar')).toBeInTheDocument();
  });

  it('is hidden when closed', () => {
    render(<SessionDrawer open={false} onClose={vi.fn()} sidebar={null} />);
    expect(screen.queryByRole('dialog', { name: 'Sessions' })).not.toBeInTheDocument();
  });

  it('dismisses with Escape', async () => {
    const onClose = vi.fn();
    render(<SessionDrawer open onClose={onClose} sidebar={null} />);
    await userEvent.keyboard('{Escape}');
    expect(onClose).toHaveBeenCalled();
  });
});
