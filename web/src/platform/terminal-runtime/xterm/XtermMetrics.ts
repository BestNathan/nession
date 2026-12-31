import type { Terminal } from '@xterm/xterm';
import { FALLBACK_CELL, type PixelSize } from '../grid';
import type {
  TerminalBufferSnapshot,
  TerminalCellSize,
  TerminalClientRect,
  TerminalModeSnapshot,
  TerminalMouseTrackingMode,
} from '../emulator';

/**
 * The single compatibility adapter for xterm private/read-model access (#2581).
 *
 * Everything the engine reports upwards — measured cells, buffer position,
 * application modes, and the logical lines link matching runs on — is read
 * here. This file is the ONE place allowed to touch `_core`; the
 * `nession/no-direct-xterm` rule enforces that, and its negative fixture proves
 * the rule rejects the same access anywhere else.
 */

/** xterm's render service, read structurally — these are private fields. */
interface TerminalInternals {
  _core?: {
    _renderService?: {
      dimensions?: { css?: { cell?: PixelSize } };
    };
  };
}

/**
 * The cell size xterm is rendering with.
 *
 * Read from the render service rather than measured, so every caller computes a
 * grid from the same numbers xterm will use to draw it. The access *throws*
 * until the renderer has finished its first layout pass (right after `open()`,
 * under a StrictMode remount, or while WebGL is still initialising), so it is
 * guarded. `null` means "not measured" and nothing else.
 */
export function measuredCellDimensionsOf(terminal: Terminal): PixelSize | null {
  try {
    const rs = (terminal as unknown as TerminalInternals)._core?._renderService;
    const cell = rs?.dimensions?.css?.cell;
    if (!cell || !cell.width || !cell.height) {
      return null;
    }
    return { width: cell.width, height: cell.height };
  } catch {
    return null;
  }
}

/**
 * `measuredCellDimensionsOf` with a conservative fallback.
 *
 * For a caller that must produce *a* number now. A caller that can wait should
 * use the measurement directly: fitting a grid to the fallback cell asks for
 * the wrong number of columns, and if nothing resizes the container afterwards
 * nothing corrects it.
 */
export function cellDimensionsOf(terminal: Terminal): PixelSize {
  return measuredCellDimensionsOf(terminal) ?? FALLBACK_CELL;
}

/** The measured cell as the emulator port's `TerminalCellSize`. */
export function cellSizeOf(terminal: Terminal): TerminalCellSize {
  const cell = cellDimensionsOf(terminal);
  return { width: cell.width, height: cell.height };
}

export function readBufferSnapshot(terminal: Terminal): TerminalBufferSnapshot {
  const buffer = terminal.buffer.active;
  return {
    type: buffer.type,
    length: buffer.length,
    viewportY: buffer.viewportY,
    cursorX: buffer.cursorX,
    cursorY: buffer.cursorY,
  };
}

const MOUSE_TRACKING_MODES: ReadonlySet<string> = new Set<string>([
  'none', 'x10', 'vt200', 'drag', 'any',
]);

/** The application modes surfaced to interaction adapters. */
export function readModeSnapshot(terminal: Terminal): TerminalModeSnapshot {
  const raw = terminal.modes.mouseTrackingMode as string;
  const mouseTrackingMode = (MOUSE_TRACKING_MODES.has(raw) ? raw : 'none') as TerminalMouseTrackingMode;
  return {
    applicationCursorKeysMode: terminal.modes.applicationCursorKeysMode,
    bracketedPasteMode: terminal.modes.bracketedPasteMode,
    mouseTrackingMode,
    alternateBuffer: terminal.buffer.active.type === 'alternate',
  };
}

/** Where one UTF-16 code unit of a logical line lives in the buffer. */
export interface LogicalLineCell {
  /** Absolute buffer line (1-based), as xterm's link provider addresses it. */
  readonly bufferLine: number;
  /** 0-based cell column of the character's first cell. */
  readonly cell: number;
  /** The cell width xterm reports for the character (1 or 2). */
  readonly width: number;
}

/** A physical line plus its wrapped continuations, trimmed at the right. */
export interface LogicalTerminalLine {
  readonly startBufferLine: number;
  readonly endBufferLine: number;
  readonly text: string;
  /**
   * One entry per UTF-16 code unit of {@link text}. A wide character occupies
   * two entries with the same cell; a combining sequence keeps all its code
   * units on the cell xterm stores them in.
   */
  readonly cells: readonly LogicalLineCell[];
  /** Terminal display-column width for single-row lines (handles CJK/emoji). */
  readonly displayWidth?: number;
}

/** The logical line and UTF-16 offset under one pointer position. */
export interface LogicalLinePoint {
  readonly line: LogicalTerminalLine;
  /** Offset of the character drawn at that cell, or -1 when the cell is empty. */
  readonly offset: number;
  readonly bufferLine: number;
  readonly cell: number;
  readonly width: number;
}

/**
 * Resolve a client point to the logical-line character drawn there.
 *
 * Touch activation needs the same cell → text mapping the mouse linkifier
 * uses. Reading xterm's mouse service is the sanctioned `_core` use in this
 * adapter; the caller supplies the point (a real or synthetic touch).
 */
export function logicalLinePoint(
  terminal: Terminal,
  clientX: number,
  clientY: number,
): LogicalLinePoint | null {
  const element = terminal.element;
  const core = (terminal as unknown as {
    _core?: {
      _mouseService?: {
        getCoords(
          event: { clientX: number; clientY: number },
          element: HTMLElement,
          cols: number,
          rows: number,
        ): [number, number] | undefined;
      };
    };
  })._core;
  const mouseService = core?._mouseService;
  if (!element || !mouseService) {
    return null;
  }
  const screen = element.querySelector('.xterm-screen');
  const coordElement = screen instanceof HTMLElement ? screen : element;
  const coords = mouseService.getCoords(
    { clientX, clientY },
    coordElement,
    terminal.cols,
    terminal.rows,
  );
  if (!coords) {
    return null;
  }
  const [column, row] = coords;
  const buffer = terminal.buffer.active;
  const tappedBufferLine = buffer.viewportY + row;
  // The link provider addresses a logical line by its first physical line, so
  // a tap on a wrapped continuation must walk back to the start it belongs to.
  let bufferLineNumber = tappedBufferLine;
  while (bufferLineNumber > 1 && buffer.getLine(bufferLineNumber - 1)?.isWrapped === true) {
    bufferLineNumber -= 1;
  }
  const line = readLogicalLine(terminal, bufferLineNumber);
  if (line.text.length === 0) {
    return null;
  }
  const cell = column - 1;
  const offset = line.cells.findIndex(
    (entry) =>
      entry.bufferLine === tappedBufferLine &&
      cell >= entry.cell &&
      cell < entry.cell + entry.width,
  );
  const hitCell = offset >= 0 ? line.cells[offset] : undefined;
  return {
    line,
    offset,
    bufferLine: hitCell?.bufferLine ?? tappedBufferLine,
    cell: hitCell?.cell ?? cell,
    width: hitCell?.width ?? 1,
  };
}

/** Compute the viewport-relative DOM rectangle for one buffer cell span (#4877). */
export function cellClientRect(
  terminal: Terminal,
  bufferLine: number,
  cell: number,
  width: number,
): TerminalClientRect {
  const element = terminal.element;
  const screen = element?.querySelector('.xterm-screen');
  const coordElement = screen instanceof HTMLElement ? screen : element;
  const base = coordElement?.getBoundingClientRect() ?? { left: 0, top: 0 };
  const size = cellDimensionsOf(terminal);
  const viewportRow = Math.max(0, bufferLine - 1 - terminal.buffer.active.viewportY);
  const left = base.left + cell * size.width;
  const top = base.top + viewportRow * size.height;
  const rectWidth = Math.max(size.width, width * size.width);
  const rectHeight = size.height;
  return {
    left,
    top,
    right: left + rectWidth,
    bottom: top + rectHeight,
    width: rectWidth,
    height: rectHeight,
  };
}

/**
 * Compute one tight viewport-relative bounding rectangle per physical row
 * covered by `line.cells[startOffset..endOffset)` (#5793).
 */
export function spanClientRects(
  terminal: Terminal,
  line: LogicalTerminalLine,
  startOffset: number,
  endOffset: number,
): readonly TerminalClientRect[] {
  if (startOffset < 0 || endOffset <= startOffset || startOffset >= line.cells.length) {
    return [];
  }
  const end = Math.min(endOffset, line.cells.length);
  const element = terminal.element;
  const screen = element?.querySelector('.xterm-screen');
  const coordElement = screen instanceof HTMLElement ? screen : element;
  const base = coordElement?.getBoundingClientRect() ?? { left: 0, top: 0 };
  const size = cellDimensionsOf(terminal);
  const viewportY = terminal.buffer.active.viewportY;
  const maxRows = terminal.rows;

  const rowBounds = new Map<number, { minCell: number; maxEndCell: number }>();
  for (let i = startOffset; i < end; i += 1) {
    const entry = line.cells[i]!;
    const cellEnd = entry.cell + Math.max(1, entry.width);
    const existing = rowBounds.get(entry.bufferLine);
    if (!existing) {
      rowBounds.set(entry.bufferLine, { minCell: entry.cell, maxEndCell: cellEnd });
    } else {
      if (entry.cell < existing.minCell) { existing.minCell = entry.cell; }
      if (cellEnd > existing.maxEndCell) { existing.maxEndCell = cellEnd; }
    }
  }

  const orderedLines = [...rowBounds.keys()].sort((a, b) => a - b);
  const rects: TerminalClientRect[] = [];
  for (const bufferLine of orderedLines) {
    const viewportRow = bufferLine - 1 - viewportY;
    if (viewportRow < 0 || viewportRow >= maxRows) { continue; }
    const bounds = rowBounds.get(bufferLine)!;
    const left = base.left + bounds.minCell * size.width;
    const top = base.top + viewportRow * size.height;
    const rectWidth = Math.max(size.width, (bounds.maxEndCell - bounds.minCell) * size.width);
    const rectHeight = size.height;
    rects.push({
      left,
      top,
      right: left + rectWidth,
      bottom: top + rectHeight,
      width: rectWidth,
      height: rectHeight,
    });
  }
  return rects;
}

/**
 * Read the logical line beginning at `bufferLineNumber` (1-based).
 *
 * A line whose first physical line `isWrapped` is a continuation, not the start
 * of a logical line: answering there would duplicate a match on every visual
 * row. Trailing empty cells are trimmed exactly like
 * `IBufferLine.translateToString(true)` so a match does not depend on terminal
 * width.
 */
export function readLogicalLine(terminal: Terminal, bufferLineNumber: number): LogicalTerminalLine {
  const buffer = terminal.buffer.active;
  const startIndex = bufferLineNumber - 1;
  const first = buffer.getLine(startIndex);
  if (!first || first.isWrapped) {
    return { startBufferLine: bufferLineNumber, endBufferLine: bufferLineNumber, text: '', cells: [] };
  }

  let text = '';
  const cells: LogicalLineCell[] = [];
  let index = startIndex;
  let line = first;
  // A physical line cannot hold more cells than the terminal has columns; a
  // line array may not shrink on resize, so the columns cap keeps us to what
  // is drawn.
  const width = terminal.cols;

  while (line) {
    const next = buffer.getLine(index + 1);
    const hasWrappedNext = Boolean(next && next.isWrapped);
    const length = Math.min(line.length, width);
    for (let cell = 0; cell < length; cell += 1) {
      const bufferCell = line.getCell(cell);
      if (!bufferCell) { break; }
      const cellWidth = bufferCell.getWidth();
      // A zero-width cell is the trailing half of a wide character, which the
      // cell it belongs to already represents.
      if (cellWidth === 0) { continue; }
      const rawChars = bufferCell.getChars();
      // xterm leaves an empty padding cell at the right edge when wrapping a
      // width-2 CJK/emoji glyph to the next row; skip emitting a synthetic space.
      if (hasWrappedNext && cell === length - 1 && rawChars === '') { continue; }
      const chars = rawChars || ' ';
      text += chars;
      for (let unit = 0; unit < chars.length; unit += 1) {
        cells.push({ bufferLine: index + 1, cell, width: cellWidth });
      }
    }
    if (!next || !next.isWrapped) { break; }
    index += 1;
    line = next;
  }

  while (text.endsWith(' ')) {
    text = text.slice(0, -1);
    cells.pop();
  }

  const lastCell = cells.length > 0 ? cells[cells.length - 1] : undefined;
  const displayWidth =
    startIndex === index && lastCell ? lastCell.cell + Math.max(1, lastCell.width) : undefined;

  return {
    startBufferLine: startIndex + 1,
    endBufferLine: index + 1,
    text,
    cells,
    ...(displayWidth !== undefined ? { displayWidth } : {}),
  };
}
