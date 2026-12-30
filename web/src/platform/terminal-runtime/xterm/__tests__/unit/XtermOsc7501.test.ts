// @vitest-environment jsdom
import { describe, expect, it, vi } from 'vitest';
import { XtermEmulator } from '../../XtermEmulator';

async function flushWrites(emulator: XtermEmulator): Promise<void> {
  await new Promise<void>((resolve) => {
    emulator.terminal.write('', resolve);
  });
}

describe('XtermEmulator OSC 7501 compatibility (#5807)', () => {
  it('absorbs BEL and ST OSC 7501 frames and query probes with zero artifacts or PTY replies', async () => {
    const emulator = new XtermEmulator({ rendererType: 'dom' });
    const onData = vi.fn();
    const dataDisp = emulator.onData(onData);

    try {
      emulator.write(
        'before\x1b]7501;state=working:app=agy\x07' +
          '\x1b]7501;state=blocked:kind=permission:msg=QWxsb3c/\x1b\\' +
          '\x1b]7501;?\x07' +
          '\x1b]7501;state=idle:app=agy\x07' +
          '\x1b]7501;state=clear\x1b\\after',
      );
      await flushWrites(emulator);

      const line = emulator.terminal.buffer.active.getLine(0)?.translateToString(true);
      expect(line).toBe('beforeafter');
      expect(onData).not.toHaveBeenCalled();
    } finally {
      dataDisp.dispose();
      emulator.dispose();
    }
  });
});
