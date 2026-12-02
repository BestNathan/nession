import { describe, expect, it, vi } from 'vitest';
import type { Terminal } from '@xterm/xterm';
import { XtermPixelScroll } from '@/platform/terminal-runtime/xterm/XtermPixelScroll';

function makeFakeTerminal(initialViewportY = 16, length = 40, rows = 24) {
  const screen = {
    isConnected: true,
    style: { transform: '' },
  } as unknown as HTMLElement;
  const element = {
    querySelector: (selector: string) => (selector === '.xterm-screen' ? screen : null),
  } as unknown as HTMLElement;
  const buffer = { viewportY: initialViewportY, length };
  const scrollLines = vi.fn((delta: number) => {
    buffer.viewportY = Math.max(0, Math.min(length - rows, buffer.viewportY + delta));
  });
  const terminal = {
    element,
    rows,
    buffer: { active: buffer },
    scrollLines,
  } as unknown as Terminal;
  return { terminal, screen, buffer, scrollLines };
}

describe('XtermPixelScroll (#4680)', () => {
  it('commits whole-line scrollLines and fractional translateY in one transaction', () => {
    const { terminal, screen, buffer, scrollLines } = makeFakeTerminal(16, 40, 24);
    const adapter = new XtermPixelScroll(terminal);

    adapter.applyVisualScroll(15, 12, 0);

    expect(scrollLines).toHaveBeenCalledWith(-1);
    expect(buffer.viewportY).toBe(15);
    expect(adapter.subCellOffset).toBe(12);
    expect(adapter.totalVisualOffsetPx).toBe(12);
    expect(screen.style.transform).toBe('translateY(-12px)');
  });

  it('combines sub-cell offset and panel clearance into one transform', () => {
    const { terminal, screen } = makeFakeTerminal(16, 40, 24);
    const adapter = new XtermPixelScroll(terminal);

    adapter.applyVisualScroll(16, 4.5, 48);
    expect(adapter.totalVisualOffsetPx).toBe(52.5);
    expect(screen.style.transform).toBe('translateY(-52.5px)');

    adapter.resetSubCell();
    expect(adapter.totalVisualOffsetPx).toBe(48);
    expect(screen.style.transform).toBe('translateY(-48px)');

    adapter.setClearanceOffset(0);
    expect(adapter.totalVisualOffsetPx).toBe(0);
    expect(screen.style.transform).toBe('');
  });

  it('clears transform on unmount and re-applies on mount', () => {
    const { terminal, screen } = makeFakeTerminal(16, 40, 24);
    const adapter = new XtermPixelScroll(terminal);

    adapter.applyVisualScroll(15, 6, 32);
    expect(screen.style.transform).toBe('translateY(-38px)');

    adapter.onUnmount();
    expect(screen.style.transform).toBe('');

    adapter.onMount();
    expect(screen.style.transform).toBe('translateY(-38px)');

    adapter.dispose();
    expect(adapter.totalVisualOffsetPx).toBe(0);
    expect(screen.style.transform).toBe('');
  });
});
