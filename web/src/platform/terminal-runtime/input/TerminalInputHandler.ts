import type { TerminalInteractionController } from '../interaction/TerminalInteractionController';
import type { InputHandler } from './InputHandler';

/**
 * Terminal mode: routed programmatic/component input → shared interaction
 * layer → PTY.
 *
 * The interactive Ctrl+D chord and capsule chords do not pass through this
 * handler's bytes: the interaction controller consumes them at its own
 * key/chord boundary (#4872). Every other physical key still reaches the PTY
 * through the `onData` subscription this handler binds. Raw and programmatic
 * bytes that do arrive here — including a literal `0x04` from paste or an
 * explicit input API — keep their byte semantics (#1096).
 */
export class TerminalInputHandler implements InputHandler {
  readonly mode = 'terminal' as const;
  private unsub: (() => void) | null = null;

  constructor(private interaction: TerminalInteractionController) {}

  /**
   * Idempotent: a second activate releases the previous subscription first.
   *
   * Without this, `activate()` overwrote `unsub` and the earlier subscription
   * became unreachable — nothing held a reference to dispose it, so it stayed
   * live for the life of the terminal and every `onData` emission reached the
   * PTY once per leaked subscription (#1096).
   */
  activate(): void {
    this.unsub?.();
    this.unsub = this.interaction.bindXtermOnData();
  }

  deactivate(): void {
    this.unsub?.();
    this.unsub = null;
  }

  handle(data: string): void {
    this.interaction.sendPtyBytes(data);
  }
}
