import { describe, it, expect, vi } from 'vitest';
import { render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { SessionListHeader } from '@/app/patterns/SessionListHeader';
import { EMPTY_SESSION_MULTI_FILTERS } from '@/product/session/model/sessionAttention';

const baseProps = {
  searchOpen: true,
  viewActions: null,
  searchQuery: '',
  setSearchQuery: vi.fn(),
  multiFilters: EMPTY_SESSION_MULTI_FILTERS,
  onMultiFiltersChange: vi.fn(),
  onClearAllFilters: vi.fn(),
  activeChips: [],
  onRemoveChip: vi.fn(),
  agentOptions: [{ value: 'devbox-01', label: 'devbox-01' }],
  matchingCount: 6,
  sort: {
    label: 'Sort by',
    value: 'recent',
    options: [{ value: 'recent', label: 'Last active ↓' }],
    onChange: vi.fn(),
  },
  onRefresh: vi.fn(),
  loadingSessions: false,
};

describe('SessionListHeader', () => {
  it('keeps search visible and puts multi-select filters, sort and refresh behind the anchored non-modal popover', async () => {
    const onRefresh = vi.fn();
    render(<SessionListHeader {...baseProps} onRefresh={onRefresh} />);

    expect(screen.getByPlaceholderText('Search sessions...')).toBeInTheDocument();
    expect(screen.getByLabelText('Search sessions')).toBeInTheDocument();
    expect(screen.queryByTestId('session-list-filters-panel')).not.toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'Refresh sessions' })).not.toBeInTheDocument();

    await userEvent.click(screen.getByTestId('session-list-filters'));
    expect(await screen.findByTestId('session-list-filters-panel')).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Offline' })).toBeInTheDocument();
    expect(screen.getByRole('combobox', { name: 'Sort by' })).toBeInTheDocument();
    await userEvent.click(screen.getByRole('button', { name: 'Refresh sessions' }));
    expect(onRefresh).toHaveBeenCalledTimes(1);
  });

  it('keeps an applied status filter visible as a removable chip', async () => {
    const onRemoveChip = vi.fn();
    const chip = {
      key: 'reach:offline',
      dimension: 'reach' as const,
      value: 'offline',
      label: 'Offline',
    };
    render(
      <SessionListHeader
        {...baseProps}
        multiFilters={{ ...EMPTY_SESSION_MULTI_FILTERS, reach: ['offline'] }}
        activeChips={[chip]}
        onRemoveChip={onRemoveChip}
      />,
    );

    const renderedChip = screen.getByTestId('session-list-filter-chip');
    expect(renderedChip).toHaveTextContent('Offline');
    await userEvent.click(renderedChip);
    expect(onRemoveChip).toHaveBeenCalledWith(chip);
  });

  it('uses the large control band for the search field and token spacing', () => {
    const { container } = render(<SessionListHeader {...baseProps} />);
    const root = container.firstElementChild;
    expect(root).not.toBeNull();
    expect(root!.className).toMatch(/var\(--nession-shell-space/);
    expect(screen.getByLabelText('Search sessions').className).toMatch(/control-lg/);
    expect(screen.getByLabelText('Search sessions').className).toMatch(/radius-control/);
  });
});
