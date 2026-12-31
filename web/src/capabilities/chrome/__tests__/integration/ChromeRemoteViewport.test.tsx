import { fireEvent, render, screen } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import { ChromeRemoteViewport, type ChromeRemoteViewportProps } from '../../components/ChromeRemoteViewport';
import type { ChromeLeaseView, ChromeTabView, ChromeViewFrame } from '../../contracts';
import type { ChromeStreamStatus } from '../../hooks/useChromeWorkspace';

const TINY_PNG_B64 = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=';

function makeTab(overrides: Partial<ChromeTabView> = {}): ChromeTabView {
  return {
    handle: { chrome_id: 'chr-1', instance_id: 'inst-1', tab_id: 'tab-1' },
    url: 'https://example.test/app',
    origin: 'https://example.test',
    title: 'Example App',
    active: true,
    access: 'interactive',
    tab_ownership: 'manual',
    document_epoch: 3,
    lease: null,
    viewport: { width: 1280, height: 720, scroll_x: 0, scroll_y: 0, device_scale_factor: 1 },
    ...overrides,
  };
}

function makeFrame(overrides: Partial<ChromeViewFrame> = {}): ChromeViewFrame {
  return {
    handle: { chrome_id: 'chr-1', instance_id: 'inst-1', tab_id: 'tab-1' },
    subscription_id: 'sub-1',
    mode: 'screencast',
    document_epoch: 3,
    frame_seq: 7,
    timestamp_ms: 1000,
    mime_type: 'image/png',
    width_px: 1280,
    height_px: 720,
    byte_length: 68,
    viewport: { width: 1280, height: 720, scroll_x: 0, scroll_y: 0, device_scale_factor: 1 },
    image_b64: TINY_PNG_B64,
    ...overrides,
  };
}

function makeStreamStatus(overrides: Partial<ChromeStreamStatus> = {}): ChromeStreamStatus {
  return {
    active: false,
    mode: null,
    subscriptionId: null,
    stale: false,
    revoked: false,
    droppedFrames: 0,
    endedReason: null,
    ...overrides,
  };
}

function makeLease(overrides: Partial<ChromeLeaseView> = {}): ChromeLeaseView {
  return {
    lease_id: 'lease-1',
    lease_generation: 1,
    holder_id: 'human-1',
    holder_kind: 'human',
    acquired_at_ms: 1000,
    expires_at_ms: 99_999,
    ...overrides,
  };
}

function makeProps(overrides: Partial<ChromeRemoteViewportProps> = {}): ChromeRemoteViewportProps {
  return {
    tab: makeTab(),
    frame: makeFrame(),
    streamStatus: makeStreamStatus({ active: true, mode: 'screencast' }),
    effectiveLease: makeLease(),
    hasHumanControl: true,
    leaseConflict: null,
    holderId: 'human-1',
    inputGuard: { allowed: true },
    failure: null,
    busy: false,
    onTakeControl: vi.fn(),
    onReleaseControl: vi.fn(),
    onRefreshCapture: vi.fn(),
    onClickCoordinate: vi.fn(),
    onTypeText: vi.fn(),
    onPressKey: vi.fn(),
    onScrollViewport: vi.fn(),
    ...overrides,
  };
}

describe('ChromeRemoteViewport', () => {
  it('renders stream status badges and handles zoom and lease buttons', () => {
    const onTakeControl = vi.fn();
    const onReleaseControl = vi.fn();

    const { rerender } = render(
      <ChromeRemoteViewport
        {...makeProps({
          streamStatus: makeStreamStatus({ active: true, mode: 'screencast' }),
          hasHumanControl: true,
          onTakeControl,
          onReleaseControl,
        })}
      />,
    );
    expect(screen.getByTestId('chrome-stream-status-badge')).toHaveTextContent('Live');
    expect(screen.getByTestId('chrome-tab-access-badge')).toHaveTextContent('Interactive');

    fireEvent.click(screen.getByLabelText('Zoom in local view'));
    expect(screen.getByLabelText('Reset local zoom')).toHaveTextContent('125%');
    fireEvent.click(screen.getByLabelText('Zoom out local view'));
    expect(screen.getByLabelText('Reset local zoom')).toHaveTextContent('100%');
    fireEvent.click(screen.getByLabelText('Zoom in local view'));
    fireEvent.click(screen.getByLabelText('Reset local zoom'));
    expect(screen.getByLabelText('Reset local zoom')).toHaveTextContent('100%');

    fireEvent.click(screen.getByTestId('chrome-release-control-btn'));
    expect(onReleaseControl).toHaveBeenCalledTimes(1);

    rerender(
      <ChromeRemoteViewport
        {...makeProps({
          tab: makeTab({ access: 'read_only' }),
          hasHumanControl: false,
          streamStatus: makeStreamStatus({ active: false, mode: 'screenshot_refresh' }),
          onTakeControl,
        })}
      />,
    );
    expect(screen.getByTestId('chrome-stream-status-badge')).toHaveTextContent('Snapshot');
    expect(screen.getByTestId('chrome-tab-access-badge')).toHaveTextContent('Read only');
    expect(screen.getByTestId('chrome-take-control-btn')).toBeDisabled();

    rerender(
      <ChromeRemoteViewport
        {...makeProps({
          hasHumanControl: false,
          streamStatus: makeStreamStatus({ stale: true }),
          onTakeControl,
        })}
      />,
    );
    expect(screen.getByTestId('chrome-stream-status-badge')).toHaveTextContent('Stale');
    fireEvent.click(screen.getByTestId('chrome-take-control-btn'));
    expect(onTakeControl).toHaveBeenCalledWith(false);

    rerender(
      <ChromeRemoteViewport
        {...makeProps({
          frame: null,
          tab: null,
          hasHumanControl: false,
          streamStatus: makeStreamStatus(),
        })}
      />,
    );
    expect(screen.getByTestId('chrome-stream-status-badge')).toHaveTextContent('Idle');
    expect(screen.getByTestId('chrome-no-tab-state')).toBeInTheDocument();
  });

  it('renders conflict takeover, unauthorized/generic failure banners, revoked, and awaiting-frame states', () => {
    const onTakeControl = vi.fn();
    const onRefreshCapture = vi.fn();

    const { rerender } = render(
      <ChromeRemoteViewport
        {...makeProps({
          leaseConflict: makeLease({ holder_id: 'agent-worker', holder_kind: 'agent' }),
          onTakeControl,
          onRefreshCapture,
        })}
      />,
    );
    expect(screen.getByTestId('chrome-lease-conflict-banner')).toBeInTheDocument();
    fireEvent.click(screen.getByTestId('chrome-confirm-takeover-btn'));
    expect(onTakeControl).toHaveBeenCalledWith(true);

    rerender(
      <ChromeRemoteViewport
        {...makeProps({
          failure: {
            category: 'unauthorized',
            title: 'Unauthorized',
            detail: 'Tab not authorized',
            clearFrame: true,
          },
          onRefreshCapture,
        })}
      />,
    );
    expect(screen.getByTestId('chrome-failure-banner')).toHaveAttribute('data-failure-category', 'unauthorized');
    fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
    expect(onRefreshCapture).toHaveBeenCalledTimes(1);

    rerender(
      <ChromeRemoteViewport
        {...makeProps({
          failure: {
            category: 'offline',
            title: 'Temporary issue',
            detail: 'Try again',
            clearFrame: false,
          },
          onRefreshCapture,
        })}
      />,
    );
    expect(screen.getByTestId('chrome-failure-banner')).toHaveAttribute('data-failure-category', 'offline');

    rerender(
      <ChromeRemoteViewport
        {...makeProps({
          streamStatus: makeStreamStatus({ revoked: true }),
          frame: null,
        })}
      />,
    );
    expect(screen.getByTestId('chrome-stream-status-badge')).toHaveTextContent('Revoked');
    expect(screen.getByTestId('chrome-revoked-state')).toBeInTheDocument();

    rerender(
      <ChromeRemoteViewport
        {...makeProps({
          frame: null,
          streamStatus: makeStreamStatus(),
          onRefreshCapture,
        })}
      />,
    );
    expect(screen.getByTestId('chrome-awaiting-frame-state')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Capture screenshot' }));
    expect(onRefreshCapture).toHaveBeenCalledTimes(2);
  });

  it('dispatches pointer clicks, wheel scrolling, modified special keys, and IME-safe text input', () => {
    const onClickCoordinate = vi.fn();
    const onTypeText = vi.fn();
    const onPressKey = vi.fn();
    const onScrollViewport = vi.fn();

    const { rerender } = render(
      <ChromeRemoteViewport
        {...makeProps({
          onClickCoordinate,
          onTypeText,
          onPressKey,
          onScrollViewport,
        })}
      />,
    );

    const img = screen.getByTestId('chrome-remote-frame-img');
    vi.spyOn(img, 'getBoundingClientRect').mockReturnValue({
      x: 0,
      y: 0,
      left: 0,
      top: 0,
      right: 640,
      bottom: 360,
      width: 640,
      height: 360,
      toJSON: () => ({}),
    });
    fireEvent.click(img, { clientX: 320, clientY: 180 });
    expect(onClickCoordinate).toHaveBeenCalledWith(expect.objectContaining({ x: 640, y: 360 }));

    const stage = screen.getByTestId('chrome-viewport-stage');
    fireEvent.wheel(stage, { deltaX: 12, deltaY: -40 });
    expect(onScrollViewport).toHaveBeenCalledWith(12, -40);

    fireEvent.keyDown(stage, { key: 'ArrowDown', ctrlKey: true, shiftKey: true, altKey: true, metaKey: true });
    expect(onPressKey).toHaveBeenCalledWith('ArrowDown', ['Control', 'Meta', 'Alt', 'Shift']);

    // Non-special key does not dispatch.
    fireEvent.keyDown(stage, { key: 'a' });
    expect(onPressKey).toHaveBeenCalledTimes(1);

    const input = screen.getByTestId('chrome-remote-text-input');
    // IME composition blocks submission.
    fireEvent.compositionStart(input);
    fireEvent.change(input, { target: { value: 'nihao' } });
    fireEvent.keyDown(input, { key: 'Enter' });
    expect(onTypeText).not.toHaveBeenCalled();

    fireEvent.compositionEnd(input);
    fireEvent.click(screen.getByTestId('chrome-send-text-btn'));
    expect(onTypeText).toHaveBeenCalledWith('nihao', false);

    // Clicking Enter with empty text sends key press.
    fireEvent.click(screen.getByTestId('chrome-send-enter-btn'));
    expect(onPressKey).toHaveBeenCalledWith('Enter');

    // Pressing Enter in text input submits text.
    fireEvent.change(input, { target: { value: 'query' } });
    fireEvent.keyDown(input, { key: 'Enter' });
    expect(onTypeText).toHaveBeenCalledWith('query', true);

    rerender(
      <ChromeRemoteViewport
        {...makeProps({
          inputGuard: { allowed: false, reason: 'observing', message: 'Take control to interact.' },
          onClickCoordinate,
          onScrollViewport,
          onPressKey,
        })}
      />,
    );
    expect(screen.getByTestId('chrome-input-guard-message')).toHaveTextContent('Take control to interact.');
    fireEvent.click(screen.getByTestId('chrome-remote-frame-img'), { clientX: 100, clientY: 100 });
    fireEvent.wheel(screen.getByTestId('chrome-viewport-stage'), { deltaX: 10, deltaY: 20 });
    fireEvent.keyDown(screen.getByTestId('chrome-viewport-stage'), { key: 'Enter' });
    expect(onClickCoordinate).toHaveBeenCalledTimes(1);
    expect(onScrollViewport).toHaveBeenCalledTimes(1);
    expect(onPressKey).toHaveBeenCalledTimes(2);
  });
});
