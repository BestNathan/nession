import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { describe, expect, it, vi } from 'vitest';
import { TimerRunDetailView } from '../../components/TimerRunDetailView';
import type {
  TimerRunLogPayload,
  TimerRunLogResponsePayload,
  TimerRunRecord,
  TimerRunTimelineResponsePayload,
} from '../../TimerPlugin';

function makeRun(overrides: Partial<TimerRunRecord> = {}): TimerRunRecord {
  return {
    run_id: 'run-cov-1',
    timer_id: 'timer-cov',
    agent_id: 'agent-a',
    epoch: 1,
    desired_revision: 1,
    config_revision: 1,
    planned_slot_ms: 1_700_000_000_000,
    idempotency_key: 'idem-cov-1',
    executor_type: 'worker_execution',
    executor_version: 1,
    trigger_source: 'manual',
    status: 'running',
    attempt: 1,
    possible_external_side_effect: false,
    exactly_once_guaranteed: false,
    local_log_retained: true,
    cleanup_status: 'pending',
    session_name: 'wk-cov-1',
    conversation_id: 'conv-cov-1',
    worker_id: 'worker-audit',
    worker_revision: 3,
    work_ref: '#5773',
    created_at_ms: 1_700_000_000_000,
    started_at_ms: 1_700_000_000_000,
    updated_at_ms: 1_700_000_005_000,
    ...overrides,
  };
}

describe('TimerRunDetailView', () => {
  it('retries failed timeline load, renders truncated & metadata events, and invokes run actions', async () => {
    const user = userEvent.setup();
    const onCancelRun = vi.fn();
    const onKeepSession = vi.fn();
    const onOpenSession = vi.fn();
    const onBack = vi.fn();

    let timelineCalls = 0;
    const onLoadTimeline = vi.fn(async (): Promise<TimerRunTimelineResponsePayload> => {
      timelineCalls += 1;
      if (timelineCalls === 1) {
        return { success: false, available: false, error: 'temporary relay error', events: [], truncated: false };
      }
      if (timelineCalls === 2) {
        throw new Error('network dropped');
      }
      return {
        success: true,
        available: true,
        truncated: true,
        quiet_terminal_count: 4,
        events: [
          {
            seq: 1,
            stage: 'trigger_received',
            level: 'info',
            ts_ms: 1_700_000_000_000,
            summary: 'Run triggered manually',
            metadata: [{ key: 'env_keys', value: 'API_KEY,TOKEN' }],
          },
          {
            seq: 2,
            stage: 'session_ready',
            level: 'warn',
            ts_ms: 1_700_000_001_200,
            summary: 'Delayed startup',
            quiet_terminal_count: 4,
          },
          {
            seq: 3,
            stage: 'finalized',
            level: 'error',
            ts_ms: 1_700_000_002_500,
            summary: 'Transient failure',
          },
        ],
      };
    });

    const onLoadLog = vi.fn(async (): Promise<TimerRunLogResponsePayload> => ({
      success: true,
      available: true,
      truncated: false,
      has_more: false,
      next_offset: 0,
      chunks: [],
    }));

    render(
      <TimerRunDetailView
        timerId="timer-cov"
        timerName="Audit Timer"
        run={makeRun()}
        isApp={false}
        mutating={false}
        actionError="last cancel failed"
        onBack={onBack}
        onCancelRun={onCancelRun}
        onKeepSession={onKeepSession}
        onOpenSession={onOpenSession}
        onViewConversation={vi.fn()}
        onLoadTimeline={onLoadTimeline}
        onLoadLog={onLoadLog}
      />,
    );

    expect(await screen.findByTestId('timer-run-timeline-error')).toHaveTextContent(/temporary relay error/i);
    await user.click(screen.getByRole('button', { name: 'Retry' }));
    expect(await screen.findByTestId('timer-run-timeline-error')).toHaveTextContent(/network dropped/i);
    await user.click(screen.getByRole('button', { name: 'Retry' }));

    expect(await screen.findByTestId('timer-run-timeline-panel')).toBeInTheDocument();
    expect(screen.getByTestId('timer-run-timeline-truncated')).toBeInTheDocument();
    expect(screen.getByTestId('timer-run-quiet-terminal-chip')).toHaveTextContent(/quiet_terminal ×4/i);
    expect(screen.getByText('last cancel failed')).toBeInTheDocument();
    expect(onLoadLog).not.toHaveBeenCalled();

    // Expand metadata disclosure
    await user.click(screen.getByText(/Metadata \(1 keys\)/i));
    expect(screen.getByText('API_KEY,TOKEN')).toBeInTheDocument();

    await user.click(screen.getByTestId('timer-run-open-session'));
    expect(onOpenSession).toHaveBeenCalledTimes(1);
    await user.click(screen.getByRole('button', { name: 'Cancel run' }));
    expect(onCancelRun).toHaveBeenCalledWith('run-cov-1');
    await user.click(screen.getByRole('button', { name: 'Keep Session' }));
    expect(onKeepSession).toHaveBeenCalledWith('run-cov-1');
    await user.click(screen.getByTestId('timer-run-detail-back'));
    expect(onBack).toHaveBeenCalledTimes(1);
  });

  it('supports log load older, refresh tail, search filter, copy, truncation notice, and log error/unavailable transitions', async () => {
    const user = userEvent.setup();
    const writeText = vi.fn(async () => {});
    Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      value: { writeText },
    });

    const onLoadTimeline = vi.fn(async (): Promise<TimerRunTimelineResponsePayload> => ({
      success: true,
      available: true,
      truncated: false,
      events: [],
    }));

    let phase: 'init' | 'older' | 'tail' | 'offline' = 'init';
    const onLoadLog = vi.fn(async (payload: TimerRunLogPayload): Promise<TimerRunLogResponsePayload> => {
      if (payload.cursor_offset === 10) {
        phase = 'older';
        return {
          success: true,
          available: true,
          truncated: true,
          has_more: false,
          next_offset: 30,
          chunks: [
            { offset: 0, level: 'info', stage: 'triggered', message: 'oldest line', text: '[t0] [triggered] [info] oldest line' },
          ],
        };
      }
      if (payload.cursor_offset === 30) {
        if (phase === 'tail') {
          return {
            success: true,
            available: false,
            unavailable_reason: 'agent_offline',
            truncated: false,
            has_more: false,
            next_offset: 30,
            chunks: [],
          };
        }
        phase = 'tail';
        return {
          success: true,
          available: true,
          truncated: false,
          has_more: false,
          next_offset: 30,
          chunks: [
            { offset: 30, level: 'error', stage: 'failed', message: 'tail boom', text: '[t3] [failed] [error] tail boom' },
          ],
        };
      }
      return {
        success: true,
        available: true,
        truncated: false,
        has_more: true,
        next_offset: 30,
        chunks: [
          { offset: 10, level: 'info', stage: 'prepared', message: 'env_keys=[API_KEY]', text: '[t1] [prepared] [info] env_keys=[API_KEY]' },
        ],
      };
    });

    render(
      <TimerRunDetailView
        timerId="timer-cov"
        timerName="Audit Timer"
        run={makeRun()}
        isApp={false}
        mutating={false}
        actionError={null}
        onBack={vi.fn()}
        onCancelRun={vi.fn()}
        onKeepSession={vi.fn()}
        onOpenSession={vi.fn()}
        onViewConversation={vi.fn()}
        onLoadTimeline={onLoadTimeline}
        onLoadLog={onLoadLog}
      />,
    );

    expect(await screen.findByText(/No timeline events recorded yet/i)).toBeInTheDocument();

    // Switch to log tab -> fetches initial chunk
    await user.click(screen.getByTestId('timer-run-tab-log'));
    expect(await screen.findByTestId('timer-run-log-lines')).toHaveTextContent(/env_keys=\[API_KEY\]/);

    // Load older chunk
    await user.click(screen.getByTestId('timer-run-log-load-older'));
    expect(await screen.findByTestId('timer-run-log-lines')).toHaveTextContent(/oldest line/);
    expect(screen.getByTestId('timer-run-log-truncated')).toBeInTheDocument();

    // Refresh tail appends error line
    await user.click(screen.getByTestId('timer-run-log-refresh-tail'));
    expect(await screen.findByTestId('timer-run-log-lines')).toHaveTextContent(/tail boom/);

    // Search filters to matching line, copy writes filtered text
    await user.type(screen.getByTestId('timer-run-log-search'), 'tail boom');
    expect(screen.getByTestId('timer-run-log-lines')).not.toHaveTextContent(/oldest line/);
    await user.click(screen.getByTestId('timer-run-log-copy'));
    await waitFor(() => {
      expect(writeText).toHaveBeenCalledWith('[t3] [failed] [error] tail boom');
    });

    // Clear search -> unmatched query shows empty message
    await user.clear(screen.getByTestId('timer-run-log-search'));
    await user.type(screen.getByTestId('timer-run-log-search'), 'zzz-no-match');
    expect(screen.getByTestId('timer-run-log-lines')).toHaveTextContent(/No matching log lines/i);

    // Refresh tail when agent goes offline degrades honestly
    await user.click(screen.getByTestId('timer-run-log-refresh-tail'));
    expect(await screen.findByTestId('timer-run-log-unavailable')).toHaveTextContent(/agent_offline/i);
  });

  it('shows log error banner on relay failure or thrown error', async () => {
    const user = userEvent.setup();
    const onLoadTimeline = vi.fn(async (): Promise<TimerRunTimelineResponsePayload> => ({
      success: true,
      available: true,
      truncated: false,
      events: [],
    }));
    const onLoadLog = vi.fn(async (): Promise<TimerRunLogResponsePayload> => ({
      success: false,
      available: false,
      chunks: [],
      truncated: false,
      has_more: false,
      next_offset: 0,
      error: 'relay rejected request',
    }));

    const { unmount } = render(
      <TimerRunDetailView
        timerId="timer-cov"
        timerName="Audit Timer"
        run={makeRun({ status: 'completed', cleanup_status: 'reclaimed', keep_session: true })}
        isApp={false}
        mutating={false}
        actionError={null}
        onBack={vi.fn()}
        onCancelRun={vi.fn()}
        onKeepSession={vi.fn()}
        onOpenSession={vi.fn()}
        onViewConversation={vi.fn()}
        onLoadTimeline={onLoadTimeline}
        onLoadLog={onLoadLog}
      />,
    );

    await user.click(screen.getByTestId('timer-run-tab-log'));
    expect(await screen.findByTestId('timer-run-log-error')).toHaveTextContent(/relay rejected request/i);
    unmount();

    const throwingLog = vi.fn(async (): Promise<TimerRunLogResponsePayload> => {
      throw new Error('socket closed');
    });
    render(
      <TimerRunDetailView
        timerId="timer-cov"
        timerName="Audit Timer"
        run={makeRun({ status: 'completed', cleanup_status: 'reclaimed' })}
        isApp={false}
        mutating={false}
        actionError={null}
        onBack={vi.fn()}
        onCancelRun={vi.fn()}
        onKeepSession={vi.fn()}
        onOpenSession={vi.fn()}
        onViewConversation={vi.fn()}
        onLoadTimeline={onLoadTimeline}
        onLoadLog={throwingLog}
      />,
    );

    await user.click(screen.getByTestId('timer-run-tab-log'));
    expect(await screen.findByTestId('timer-run-log-error')).toHaveTextContent(/socket closed/i);
  });
});
