import { describe, it, expect, vi } from 'vitest';
import { render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { SessionListHeader } from '@/app/patterns/SessionListHeader';

const baseProps = {
  searchOpen: true,
  viewActions: null,
  searchQuery: '',
  setSearchQuery: vi.fn(),
  filters: [{ label: 'Agent status', value: '', options: [{ value: '', label: 'All statuses' }, { value: 'offline', label: 'Offline' }], onChange: vi.fn() }],
  sort: { label: 'Sort by', value: 'recent', options: [{ value: 'recent', label: 'Last active ↓' }], onChange: vi.fn() },
  onRefresh: vi.fn(),
  loadingSessions: false,
};

describe('SessionListHeader', () => {
  it('keeps search visible and puts filters, sort and refresh behind one disclosure', async () => {
    const onRefresh = vi.fn();
    render(
      <SessionListHeader
        {...baseProps}
        onRefresh={onRefresh}
      />,
    );

    expect(screen.getByPlaceholderText('Search sessions...')).toBeInTheDocument();
    expect(screen.getByLabelText('Search sessions')).toBeInTheDocument();
    expect(screen.queryByRole('combobox', { name: 'Agent status' })).not.toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'Refresh sessions' })).not.toBeInTheDocument();

    await userEvent.click(screen.getByTestId('session-list-filters'));
    expect(await screen.findByRole('combobox', { name: 'Agent status' })).toBeInTheDocument();
    expect(screen.getByRole('combobox', { name: 'Sort by' })).toBeInTheDocument();
    await userEvent.click(screen.getByRole('button', { name: 'Refresh sessions' }));
    expect(onRefresh).toHaveBeenCalledTimes(1);
  });

  it('keeps an applied status filter visible as a removable chip', async () => {
    const setStatusFilter = vi.fn();
    render(
      <SessionListHeader
        {...baseProps}
        filters={[{ ...baseProps.filters[0], value: 'offline', onChange: setStatusFilter }]}
      />,
    );

    const chip = screen.getByTestId('session-list-filter-chip');
    expect(chip).toHaveTextContent('Offline');
    await userEvent.click(chip);
    expect(setStatusFilter).toHaveBeenCalledWith('');
  });

  it('uses the large control band for the search field and token spacing', () => {
    const { container } = render(<SessionListHeader {...baseProps} />);
    const root = container.firstElementChild;
    expect(root).not.toBeNull();
    expect(root!.className).toMatch(/var\(--nession-shell-space/);
    expect(screen.getByLabelText('Search sessions').className).toMatch(
      /control-lg/,
    );
    expect(screen.getByLabelText('Search sessions').className).toMatch(
      /radius-control/,
    );
  });
});
