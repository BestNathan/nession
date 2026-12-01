// @vitest-environment jsdom
import { describe, expect, it, vi } from 'vitest';
import { act, renderHook } from '@testing-library/react';
import type { FileSaveOutcome } from '@/capabilities/files';
import {
  useFilesWebSwitchGuard,
  type FilesWebSelection,
} from '../../useFilesWebSwitchGuard';

function file(path: string): FilesWebSelection {
  return {
    ref: { sourceId: 'source-1', path },
    filename: path,
    size: 10,
  };
}

describe('useFilesWebSwitchGuard (#3171)', () => {
  it('switches a clean file directly and keeps the source-scoped selection', () => {
    const { result } = renderHook(() => useFilesWebSwitchGuard('source-1'));
    act(() => result.current.requestFile(file('a.txt')));
    expect(result.current.selected?.ref.path).toBe('a.txt');
    act(() => result.current.requestFile(file('b.txt')));
    expect(result.current.selected?.ref.path).toBe('b.txt');
    expect(result.current.switchState.pending).toBeNull();
  });

  it('repositions a same-file selection at a new Terminal location without a switch', () => {
    const { result } = renderHook(() => useFilesWebSwitchGuard('source-1'));
    // #3187 SC-04: a plain path opens at the start, then the same document is
    // activated at a new line/column. The mounted viewer repositions from
    // initialLine/initialColumn; this must not be treated as a same-file no-op.
    act(() => result.current.requestFile(file('a.txt')));
    expect(result.current.selected?.line).toBeUndefined();

    act(() => result.current.onDirtyChange(true));
    act(() => result.current.requestFile({ ...file('a.txt'), line: 12, column: 4 }));
    expect(result.current.selected?.ref.path).toBe('a.txt');
    expect(result.current.selected?.line).toBe(12);
    expect(result.current.selected?.column).toBe(4);
    // A view move on the same document keeps the draft and creates no switch.
    expect(result.current.switchState.pending).toBeNull();

    act(() => result.current.requestFile({ ...file('a.txt'), line: 3, column: 2 }));
    expect(result.current.selected?.line).toBe(3);
    expect(result.current.selected?.column).toBe(2);

    // #3171's guard still owns a real different-file switch from the draft.
    act(() => result.current.requestFile(file('b.txt')));
    expect(result.current.switchState.pending?.ref.path).toBe('b.txt');
    expect(result.current.selected?.ref.path).toBe('a.txt');
  });

  it('keeps A and its draft on cancel; only discard opens B', () => {
    const { result } = renderHook(() => useFilesWebSwitchGuard('source-1'));
    act(() => result.current.requestFile(file('a.txt')));
    act(() => result.current.onDirtyChange(true));

    act(() => result.current.requestFile(file('b.txt')));
    expect(result.current.selected?.ref.path).toBe('a.txt');
    expect(result.current.switchState.pending?.ref.path).toBe('b.txt');

    act(() => result.current.switchState.cancel());
    expect(result.current.selected?.ref.path).toBe('a.txt');
    expect(result.current.switchState.pending).toBeNull();

    act(() => result.current.requestFile(file('b.txt')));
    act(() => result.current.switchState.discard());
    expect(result.current.selected?.ref.path).toBe('b.txt');
    expect(result.current.switchState.pending).toBeNull();
  });

  it('opens the first pending target and ignores repeated B/C requests', () => {
    const { result } = renderHook(() => useFilesWebSwitchGuard('source-1'));
    act(() => result.current.requestFile(file('a.txt')));
    act(() => result.current.onDirtyChange(true));
    act(() => result.current.requestFile(file('b.txt')));
    act(() => result.current.requestFile(file('c.txt')));
    expect(result.current.switchState.pending?.ref.path).toBe('b.txt');
    act(() => result.current.switchState.discard());
    expect(result.current.selected?.ref.path).toBe('b.txt');
  });

  it('switches only after a successful guarded save; failure keeps A and the error', async () => {
    const { result } = renderHook(() => useFilesWebSwitchGuard('source-1'));
    let outcome: FileSaveOutcome = 'saved';
    act(() => result.current.requestFile(file('a.txt')));
    act(() => result.current.onDirtyChange(true));
    act(() => result.current.onSaveHandlerChange(async () => outcome));

    act(() => result.current.requestFile(file('b.txt')));
    await act(async () => {
      await result.current.switchState.save();
    });
    expect(result.current.selected?.ref.path).toBe('b.txt');

    // Re-open A dirty, fail the save, and confirm the draft stays selected.
    act(() => result.current.requestFile(file('a.txt')));
    act(() => result.current.onDirtyChange(true));
    outcome = 'failed';
    act(() => result.current.requestFile(file('c.txt')));
    await act(async () => {
      await result.current.switchState.save();
    });
    expect(result.current.selected?.ref.path).toBe('a.txt');
    expect(result.current.switchState.pending?.ref.path).toBe('c.txt');
    expect(result.current.switchState.error).toContain('could not be saved');

    // A conflict is owned by the viewer's conflict dialog: no switch, no
    // duplicate decision left in the navigation guard.
    outcome = 'conflict';
    await act(async () => {
      await result.current.switchState.save();
    });
    expect(result.current.selected?.ref.path).toBe('a.txt');
    expect(result.current.switchState.pending).toBeNull();
  });

  it('proceeds after an in-flight toolbar save completes and blocks a pending save', async () => {
    const { result } = renderHook(() => useFilesWebSwitchGuard('source-1'));
    const handler = vi.fn(async () => 'saved' as const);
    act(() => result.current.requestFile(file('a.txt')));
    act(() => result.current.onSaveHandlerChange(handler));
    act(() => result.current.onDirtyChange(true));
    act(() => result.current.onSavingChange(true));
    act(() => result.current.requestFile(file('b.txt')));
    expect(result.current.switchState.pending?.ref.path).toBe('b.txt');

    // The guard's own Save must not start a second write while one is in flight.
    await act(async () => {
      await result.current.switchState.save();
    });
    expect(handler).not.toHaveBeenCalled();

    // The in-flight save succeeded; the committed edit proceeds to B.
    act(() => {
      result.current.onDirtyChange(false);
      result.current.onSavingChange(false);
    });
    expect(result.current.selected?.ref.path).toBe('b.txt');
  });

  it('keeps the guard and explains a failed in-flight save', () => {
    const { result } = renderHook(() => useFilesWebSwitchGuard('source-1'));
    act(() => result.current.requestFile(file('a.txt')));
    act(() => result.current.onDirtyChange(true));
    act(() => result.current.onSavingChange(true));
    act(() => result.current.requestFile(file('b.txt')));
    act(() => result.current.onSavingChange(false));
    expect(result.current.selected?.ref.path).toBe('a.txt');
    expect(result.current.switchState.pending?.ref.path).toBe('b.txt');
    expect(result.current.switchState.error).toContain('did not complete');
  });

  it('keeps A and the open decision when the guarded save persisted an older snapshot (#3959)', async () => {
    const { result } = renderHook(() => useFilesWebSwitchGuard('source-1'));
    let outcome: FileSaveOutcome = 'saved-dirty';
    act(() => result.current.requestFile(file('a.txt')));
    act(() => result.current.onDirtyChange(true));
    act(() => result.current.onSaveHandlerChange(async () => outcome));
    act(() => result.current.requestFile(file('b.txt')));

    await act(async () => {
      await result.current.switchState.save();
    });

    // The write succeeded, but the editor holds newer content than the
    // committed snapshot: A stays mounted and the one decision stays open.
    expect(result.current.selected?.ref.path).toBe('a.txt');
    expect(result.current.switchState.pending?.ref.path).toBe('b.txt');
    expect(result.current.switchState.error).toBeNull();
    expect(result.current.switchState.guardSaving).toBe(false);

    // Rapid alternate targets cannot replace or bypass the open decision.
    act(() => result.current.requestFile(file('c.txt')));
    expect(result.current.switchState.pending?.ref.path).toBe('b.txt');

    // A later save that commits the current draft may proceed to B.
    outcome = 'saved';
    await act(async () => {
      await result.current.switchState.save();
    });
    expect(result.current.selected?.ref.path).toBe('b.txt');
    expect(result.current.switchState.pending).toBeNull();
  });

  it('lets explicit Discard proceed after a partial guarded save (#3959)', async () => {
    const { result } = renderHook(() => useFilesWebSwitchGuard('source-1'));
    act(() => result.current.requestFile(file('a.txt')));
    act(() => result.current.onDirtyChange(true));
    act(() => result.current.onSaveHandlerChange(async () => 'saved-dirty'));
    act(() => result.current.requestFile(file('b.txt')));
    await act(async () => {
      await result.current.switchState.save();
    });
    expect(result.current.selected?.ref.path).toBe('a.txt');

    act(() => result.current.switchState.discard());
    expect(result.current.selected?.ref.path).toBe('b.txt');
    expect(result.current.switchState.pending).toBeNull();
  });

  it('keeps A and the draft when a save after a partial guarded save fails (#3959)', async () => {
    const { result } = renderHook(() => useFilesWebSwitchGuard('source-1'));
    let outcome: FileSaveOutcome = 'saved-dirty';
    act(() => result.current.requestFile(file('a.txt')));
    act(() => result.current.onDirtyChange(true));
    act(() => result.current.onSaveHandlerChange(async () => outcome));
    act(() => result.current.requestFile(file('b.txt')));
    await act(async () => {
      await result.current.switchState.save();
    });

    outcome = 'failed';
    await act(async () => {
      await result.current.switchState.save();
    });
    expect(result.current.selected?.ref.path).toBe('a.txt');
    expect(result.current.switchState.pending?.ref.path).toBe('b.txt');
    expect(result.current.switchState.error).toContain('could not be saved');
  });

  it('does not re-decide a partial guarded save from the viewer saving report (#3959)', async () => {
    const { result } = renderHook(() => useFilesWebSwitchGuard('source-1'));
    act(() => result.current.requestFile(file('a.txt')));
    act(() => result.current.onDirtyChange(true));
    act(() => result.current.onSaveHandlerChange(async () => {
      // The viewer reports its own save lifecycle around the deferred write,
      // including the newer edit typed while that write was pending.
      act(() => result.current.onSavingChange(true));
      act(() => result.current.onDirtyChange(true));
      await Promise.resolve();
      act(() => result.current.onSavingChange(false));
      return 'saved-dirty';
    }));
    act(() => result.current.requestFile(file('b.txt')));
    await act(async () => {
      await result.current.switchState.save();
    });
    expect(result.current.selected?.ref.path).toBe('a.txt');
    expect(result.current.switchState.pending?.ref.path).toBe('b.txt');
    expect(result.current.switchState.error).toBeNull();
  });

  it('resets selection and the pending decision when the source changes', () => {
    const { result, rerender } = renderHook(
      ({ key }: { key: string }) => useFilesWebSwitchGuard(key),
      { initialProps: { key: 'source-1' } },
    );
    act(() => result.current.requestFile(file('a.txt')));
    act(() => result.current.onDirtyChange(true));
    act(() => result.current.requestFile(file('b.txt')));
    rerender({ key: 'source-2' });
    expect(result.current.selected).toBeNull();
    expect(result.current.switchState.pending).toBeNull();
  });
});
