import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import type { ObservedLogicalLine } from '@/platform/terminal-runtime/emulator';
import {
  computeMeasuredPopoverPosition,
  ReferencePresentationController,
  TerminalReferenceEngine,
  TerminalReferenceHighlightOverlay,
  TerminalReferenceHoverPopover,
  TerminalReferenceRegistry,
  TerminalReferencesPeek,
  urlReferenceContribution,
  type ReferenceScope,
  type TerminalReferenceContribution,
} from '../../index';
import { filesReferenceContribution, type FileOps } from '@/capabilities/files';
import {
  claudeCodeApi,
  claudeCodeReferenceContribution,
  parseClaudeConfigFocus,
  summarizeClaudeConfigContent,
} from '@/capabilities/claude-code';
import { useRef } from 'react';

function makeScope(): ReferenceScope {
  return {
    sessionId: 'sess-1',
    instanceId: 'inst-1',
    agentId: 'agent-1',
    sourceId: 'session:sess-1',
    contextRevision: 1,
  };
}

function makeLine(text: string): ObservedLogicalLine {
  return {
    buffer: 'normal',
    generation: 1,
    logicalLineId: 'normal-1-L1',
    revision: 1,
    startBufferLine: 1,
    endBufferLine: 1,
    text,
    osc8Spans: [],
    visible: true,
  };
}

function makeFileOps(overrides: Partial<FileOps> = {}): FileOps {
  return {
    listDir: vi.fn(async (dir: string) => {
      if (dir === '.claude') {
        return {
          entries: [{
            name: 'settings.json',
            path: '.claude/settings.json',
            full_path: '/repo/.claude/settings.json',
            is_dir: false,
            size: 120,
            modified: 0,
          }],
        };
      }
      if (dir === 'src/deep') {
        return {
          entries: [{
            name: 'target.py',
            path: 'src/deep/target.py',
            full_path: '/repo/src/deep/target.py',
            is_dir: false,
            size: 64,
            modified: 0,
          }],
        };
      }
      return {
        entries: [
          {
            name: 'main.rs',
            path: 'src/main.rs',
            full_path: '/repo/src/main.rs',
            is_dir: false,
            size: 120,
            modified: 0,
          },
          {
            name: 'deep',
            path: 'src/deep',
            full_path: '/repo/src/deep',
            is_dir: true,
            size: 0,
            modified: 0,
          },
        ],
      };
    }),
    readFile: vi.fn(async () => ({
      path: 'src/main.rs',
      content: btoa('fn main() {\n  println!("hi");\n}\n'),
      mime_type: 'text/plain',
    })),
    writeFile: vi.fn(async () => ({ path: '', written: 0 })),
    deleteFile: vi.fn(async () => ({ path: '', success: true })),
    createDir: vi.fn(async () => ({ path: '', success: true })),
    renameFile: vi.fn(async () => ({ from: '', to: '', success: true })),
    getCwd: vi.fn(async () => ({ path: '' })),
    uploadFile: vi.fn(async () => ({ path: '', written: 0 })),
    base64Decode: (s) => atob(s),
    base64Encode: (s) => btoa(s),
    ...overrides,
  };
}

function HoverHarness({
  engine,
  presentation,
  onOpenWorkspace = vi.fn(),
  onOpenExternalUrl = vi.fn(),
}: {
  engine: TerminalReferenceEngine;
  presentation: ReferencePresentationController;
  onOpenWorkspace?: (target: { capabilityId: string; resourceId?: string; line?: number; column?: number }) => void;
  onOpenExternalUrl?: (url: string) => void;
}) {
  const ref = useRef<HTMLDivElement>(null);
  return (
    <div ref={ref} style={{ position: 'relative', width: 800, height: 600 }}>
      <TerminalReferenceHighlightOverlay
        presentation={presentation}
        containerRef={ref}
      />
      <TerminalReferenceHoverPopover
        engine={engine}
        presentation={presentation}
        containerRef={ref}
        onLocateOccurrence={() => true}
        onOpenWorkspace={onOpenWorkspace}
        onOpenExternalUrl={onOpenExternalUrl}
        onCopy={async () => true}
      />
    </div>
  );
}

describe('Terminal Reference UI & multi-capability views (SC-04/05/06/08/10)', () => {
  it('SC-04/05: multi-match settings.json shows both Files and Claude Code; lazy resolve runs ONLY for selected view; secrets masked', async () => {
    const fileOps = makeFileOps();
    const readSpy = vi.spyOn(claudeCodeApi, 'claudeCodeList').mockResolvedValue({
      available: true,
      categories: [
        { name: 'Config', icon: null, files: [{ path: 'settings.json', size: 120, content_type: 'json' }] },
      ],
    });
    const readFileSpy = vi.spyOn(claudeCodeApi, 'claudeCodeRead').mockResolvedValue({
      content_type: 'json',
      offset: 0,
      total_size: 120,
      has_more: false,
      content: JSON.stringify({
        permissions: { allow: ['Read'], deny: [] },
        hooks: { PreToolUse: [] },
        env: { ANTHROPIC_API_KEY: 'super-secret-value-MUST-NOT-LEAK' },
      }),
    });

    const registry = new TerminalReferenceRegistry();
    registry.register(filesReferenceContribution);
    registry.register(claudeCodeReferenceContribution);
    registry.register(urlReferenceContribution);

    const engine = new TerminalReferenceEngine({
      scope: makeScope(),
      registry,
      services: { fileOps },
    });
    const presentation = new ReferencePresentationController(engine.store);
    const line = makeLine('Config at ~/.claude/settings.json');
    engine.scanLines([line], 'live', 'visible');

    await waitFor(() => {
      const hitNow = engine.store.findHit(line, 14);
      expect(hitNow).not.toBeNull();
      expect(hitNow!.matches.map((m) => m.capabilityId).sort()).toEqual(['claude-code', 'files']);
    });
    const hit = engine.store.findHit(line, 14)!;
    presentation.openPickerFromHit(
      { ...hit, anchorRect: { left: 10, top: 20, right: 120, bottom: 36, width: 110, height: 16 } },
      'hover',
      true,
    );

    const onOpenWorkspace = vi.fn();
    render(
      <HoverHarness
        engine={engine}
        presentation={presentation}
        onOpenWorkspace={onOpenWorkspace}
      />,
    );

    // Picker lists BOTH Files and Claude Code; neither view has loaded business data yet!
    expect(screen.getByTestId('terminal-reference-popover')).toHaveClass('pointer-events-auto');
    expect(screen.getByTestId('terminal-reference-picker')).toBeInTheDocument();
    expect(screen.getByTestId('terminal-reference-option-files')).toBeInTheDocument();
    expect(screen.getByTestId('terminal-reference-option-claude-code')).toBeInTheDocument();
    expect(readSpy).not.toHaveBeenCalled();
    expect(fileOps.readFile).not.toHaveBeenCalled();

    // Select Claude Code -> distinct layout, section switch, key names ONLY (no secret value!).
    fireEvent.click(screen.getByTestId('terminal-reference-option-claude-code'));
    await waitFor(() => expect(readFileSpy).toHaveBeenCalledTimes(1));
    expect(screen.getByTestId('reference-view-claude-code')).toBeInTheDocument();
    fireEvent.click(screen.getByTestId('reference-claude-section-environment'));
    const detail = screen.getByTestId('reference-claude-section-detail').textContent ?? '';
    expect(detail).toContain('ANTHROPIC_API_KEY');
    expect(detail).not.toContain('super-secret-value-MUST-NOT-LEAK');

    // Deep-link action targets exact config scope + file + section.
    fireEvent.click(screen.getByTestId('reference-claude-open'));
    expect(onOpenWorkspace).toHaveBeenCalledWith({
      capabilityId: 'claude-code',
      resourceId: 'config:global:settings.json#environment',
    });

    // Verify parser round-trip and secret-masking helper directly.
    expect(parseClaudeConfigFocus('config:global:settings.json#environment')).toEqual({
      scope: 'global',
      path: 'settings.json',
      section: 'environment',
    });
    const envSummary = summarizeClaudeConfigContent(
      JSON.stringify({ env: { TOKEN: 'secret-123' } }),
    ).find((s) => s.section === 'environment')!;
    expect(envSummary.detail).toContain('TOKEN');
    expect(envSummary.detail).not.toContain('secret-123');

    readSpy.mockRestore();
    readFileSpy.mockRestore();
  });

  it('SC-04: single-match still opens Picker (never auto-skips); Escape closes; Back retains reference', async () => {
    const fileOps = makeFileOps();
    const registry = new TerminalReferenceRegistry();
    registry.register(filesReferenceContribution);

    const engine = new TerminalReferenceEngine({
      scope: makeScope(),
      registry,
      services: { fileOps },
    });
    const presentation = new ReferencePresentationController(engine.store);
    const line = makeLine('error at src/main.rs:42:8');
    engine.scanLines([line], 'live', 'visible');
    await waitFor(() => expect(engine.store.findHit(line, 12)).not.toBeNull());
    const hit = engine.store.findHit(line, 12)!;
    presentation.openPickerFromHit(
      { ...hit, anchorRect: { left: 10, top: 20, right: 120, bottom: 36, width: 110, height: 16 } },
      'hover',
      true,
    );

    render(<HoverHarness engine={engine} presentation={presentation} />);
    expect(screen.getByTestId('terminal-reference-picker')).toBeInTheDocument();
    expect(screen.getByTestId('terminal-reference-option-files')).toBeInTheDocument();

    fireEvent.click(screen.getByTestId('terminal-reference-option-files'));
    expect(screen.getByTestId('reference-view-files')).toBeInTheDocument();

    fireEvent.click(screen.getByTestId('terminal-reference-back'));
    expect(screen.getByTestId('terminal-reference-picker')).toBeInTheDocument();

    fireEvent.keyDown(document, { key: 'Escape' });
    expect(screen.queryByTestId('terminal-reference-popover')).toBeNull();
  });

  it('SC-08: ReferenceErrorBoundary isolates throwing plugin View without crashing host', () => {
    const consoleErr = vi.spyOn(console, 'error').mockImplementation(() => {});
    const ThrowingView = () => {
      throw new Error('render boom');
    };
    const broken: TerminalReferenceContribution = {
      capabilityId: 'boom-cap',
      label: 'Boom',
      match(candidate) {
        if (candidate.kind !== 'url') { return []; }
        return [{
          capabilityId: 'boom-cap',
          source: 'candidate',
          target: { kind: 'url', identity: candidate.raw, label: candidate.raw, data: {} },
          span: candidate.span,
          viewId: 'boom-cap:view',
          title: 'Boom',
          data: {},
          verification: 'confirmed',
        }];
      },
      views: [{ id: 'boom-cap:view', render: ThrowingView }],
    };

    const registry = new TerminalReferenceRegistry();
    registry.register(broken);
    registry.register(urlReferenceContribution);

    const engine = new TerminalReferenceEngine({ scope: makeScope(), registry });
    const presentation = new ReferencePresentationController(engine.store);
    const line = makeLine('https://example.org/test');
    engine.scanLines([line], 'live', 'visible');
    const hit = engine.store.findHit(line, 4)!;
    presentation.openPickerFromHit(
      { ...hit, anchorRect: { left: 10, top: 20, right: 120, bottom: 36, width: 110, height: 16 } },
      'hover',
      true,
    );

    render(<HoverHarness engine={engine} presentation={presentation} />);
    fireEvent.click(screen.getByTestId('terminal-reference-option-boom-cap'));
    expect(screen.getByTestId('terminal-reference-error-boundary')).toBeInTheDocument();
    expect(screen.getByText(/Other capabilities remain available/)).toBeInTheDocument();

    // Back recovers cleanly to Picker where peer URL view still exists.
    fireEvent.click(screen.getByRole('button', { name: 'Back to choices' }));
    expect(screen.getByTestId('terminal-reference-option-url')).toBeInTheDocument();
    consoleErr.mockRestore();
  });

  it('SC-06: Capsule References Peek shows visible & recent from same store on App without leaving Terminal', () => {
    const fileOps = makeFileOps();
    const registry = new TerminalReferenceRegistry();
    registry.register(filesReferenceContribution);
    registry.register(urlReferenceContribution);

    const engine = new TerminalReferenceEngine({
      scope: makeScope(),
      registry,
      services: { fileOps },
    });
    const presentation = new ReferencePresentationController(engine.store);
    engine.scanLines([makeLine('Open https://example.org/visible')], 'live', 'visible');
    engine.scanLines([{ ...makeLine('Old https://example.org/recent'), visible: false, logicalLineId: 'L2', startBufferLine: 2, endBufferLine: 2 }], 'live', 'background');

    const onOpenWorkspace = vi.fn();
    const onDismissHost = vi.fn();
    render(
      <TerminalReferencesPeek
        engine={engine}
        presentation={presentation}
        experience="app"
        onLocateOccurrence={() => true}
        onOpenWorkspace={onOpenWorkspace}
        onOpenExternalUrl={() => {}}
        onDismissHost={onDismissHost}
        onCopy={async () => true}
      />,
    );

    expect(screen.getByTestId('terminal-references-visible')).toBeInTheDocument();
    expect(screen.getByTestId('terminal-references-recent')).toBeInTheDocument();
    fireEvent.click(screen.getByTestId('terminal-reference-item-id:url:https://example.org/visible'));
    expect(screen.getByTestId('terminal-reference-picker')).toBeInTheDocument();
    fireEvent.click(screen.getByTestId('terminal-reference-option-url'));
    expect(screen.getByTestId('reference-view-url')).toBeInTheDocument();
    fireEvent.click(screen.getByTestId('terminal-reference-back'));
    expect(screen.getByTestId('terminal-reference-picker')).toBeInTheDocument();
    fireEvent.click(screen.getByTestId('terminal-reference-back'));
    expect(screen.getByTestId('terminal-references-visible')).toBeInTheDocument();
    expect(onOpenWorkspace).not.toHaveBeenCalled();
  });

  it('SC-04/05: Files and URL view actions (Open/Locate/Copy/Switch) work through validated Host actions', async () => {
    const fileOps = makeFileOps();
    const registry = new TerminalReferenceRegistry();
    registry.register(filesReferenceContribution);
    registry.register(claudeCodeReferenceContribution);
    registry.register(urlReferenceContribution);

    const engine = new TerminalReferenceEngine({
      scope: makeScope(),
      registry,
      services: { fileOps },
    });
    const presentation = new ReferencePresentationController(engine.store);
    const onOpenWorkspace = vi.fn();
    const onOpenExternalUrl = vi.fn();
    const onCopy = vi.fn(async () => true);
    const onLocate = vi.fn(() => true);

    const fileLine = makeLine('Edit src/main.rs:12:4');
    engine.scanLines([fileLine], 'live', 'visible');
    await waitFor(() => expect(engine.store.findHit(fileLine, 8)).not.toBeNull());
    const fileHit = engine.store.findHit(fileLine, 8)!;
    presentation.openPickerFromHit(
      { ...fileHit, anchorRect: { left: 10, top: 20, right: 120, bottom: 36, width: 110, height: 16 } },
      'hover',
      true,
    );

    const ref = { current: document.createElement('div') };
    const { rerender } = render(
      <TerminalReferenceHoverPopover
        engine={engine}
        presentation={presentation}
        containerRef={ref}
        onLocateOccurrence={onLocate}
        onOpenWorkspace={onOpenWorkspace}
        onOpenExternalUrl={onOpenExternalUrl}
        onCopy={onCopy}
      />,
    );

    fireEvent.click(screen.getByTestId('terminal-reference-option-files'));
    await waitFor(() => expect(screen.getByTestId('reference-files-open')).toBeEnabled());
    fireEvent.click(screen.getByTestId('reference-files-open'));
    expect(onOpenWorkspace).toHaveBeenCalledWith({
      capabilityId: 'files',
      resourceId: 'src/main.rs',
      entryKind: 'file',
      resolved: true,
      line: 12,
      column: 4,
    });
    fireEvent.click(screen.getByRole('button', { name: 'Locate' }));
    expect(onLocate).toHaveBeenCalledTimes(1);
    fireEvent.click(screen.getByRole('button', { name: 'Copy path' }));
    await waitFor(() => expect(onCopy).toHaveBeenCalledWith('src/main.rs'));

    // URL view open and copy actions.
    const urlLine: ObservedLogicalLine = {
      ...makeLine('https://docs.example.org/page'),
      logicalLineId: 'normal-1-L2',
      startBufferLine: 2,
      endBufferLine: 2,
    };
    engine.scanLines([urlLine], 'live', 'visible');
    const urlHit = engine.store.findHit(urlLine, 5)!;
    act(() => {
      presentation.openPickerFromHit(
        { ...urlHit, anchorRect: { left: 10, top: 20, right: 120, bottom: 36, width: 110, height: 16 } },
        'hover',
        true,
      );
    });
    rerender(
      <TerminalReferenceHoverPopover
        engine={engine}
        presentation={presentation}
        containerRef={ref}
        onLocateOccurrence={onLocate}
        onOpenWorkspace={onOpenWorkspace}
        onOpenExternalUrl={onOpenExternalUrl}
        onCopy={onCopy}
      />,
    );
    fireEvent.click(screen.getByTestId('terminal-reference-option-url'));
    fireEvent.click(screen.getByTestId('reference-url-open'));
    expect(onOpenExternalUrl).toHaveBeenCalledWith('https://docs.example.org/page');
    fireEvent.click(screen.getByRole('button', { name: 'Copy URL' }));
    await waitFor(() => expect(onCopy).toHaveBeenCalledWith('https://docs.example.org/page'));
  });

  it('SC-05: renders multi-row pointer-events-none hover highlight immediately, persists while pinned, and clears on dismiss', () => {
    const registry = new TerminalReferenceRegistry();
    registry.register(urlReferenceContribution);
    const engine = new TerminalReferenceEngine({
      scope: makeScope(),
      registry,
    });
    const presentation = new ReferencePresentationController(engine.store);
    const line = makeLine('https://example.org/wrapped-across-two-rows');
    engine.scanLines([line], 'live', 'visible');
    const hit = engine.store.findHit(line, 5)!;

    render(<HoverHarness engine={engine} presentation={presentation} />);
    // Quiet resting surface: zero overlay DOM at rest.
    expect(screen.queryByTestId('terminal-reference-highlight-overlay')).toBeNull();

    act(() => {
      presentation.scheduleHoverOpen({
        ...hit,
        anchorRect: { left: 10, top: 20, right: 200, bottom: 36, width: 190, height: 16 },
        highlightRects: [
          { left: 10, top: 20, right: 200, bottom: 36, width: 190, height: 16 },
          { left: 10, top: 36, right: 120, bottom: 52, width: 110, height: 16 },
        ],
      });
    });

    const overlay = screen.getByTestId('terminal-reference-highlight-overlay');
    expect(overlay).toHaveClass('pointer-events-none');
    expect(overlay).toHaveAttribute('aria-hidden', 'true');
    const segments = screen.getAllByTestId('terminal-reference-highlight-segment');
    expect(segments).toHaveLength(2);
    expect(segments[0]).toHaveClass('pointer-events-none');

    // Pinning via openPickerFromHit retains overlay across Picker & View until Escape/dismiss.
    act(() => {
      presentation.openPickerFromHit(
        {
          ...hit,
          anchorRect: { left: 10, top: 20, right: 200, bottom: 36, width: 190, height: 16 },
          highlightRects: [
            { left: 10, top: 20, right: 200, bottom: 36, width: 190, height: 16 },
            { left: 10, top: 36, right: 120, bottom: 52, width: 110, height: 16 },
          ],
        },
        'hover',
        true,
      );
    });
    expect(screen.getAllByTestId('terminal-reference-highlight-segment')).toHaveLength(2);

    fireEvent.keyDown(document, { key: 'Escape' });
    expect(screen.queryByTestId('terminal-reference-highlight-overlay')).toBeNull();
  });

  it('#5828 SC-05: anchors tightly above/below using real measured dimensions, union wrapped bounds, and Capsule bottom inset', () => {
    const containerRect = { left: 0, top: 0, width: 800, height: 600 };
    // Link in lower half: 110px tall Picker flips above with exact 5px gap (no 170px floating gap!).
    const bottomAnchor = { left: 20, top: 470, right: 200, bottom: 486, width: 180, height: 16 };
    const abovePos = computeMeasuredPopoverPosition({
      containerRect,
      anchorRect: bottomAnchor,
      popoverSize: { width: 320, height: 110 },
      bottomInsetPx: 64,
    });
    expect(abovePos.placement).toBe('above');
    expect(abovePos.top).toBe(470 - 5 - 110);

    // Multi-line wrapped link near top: sits 5px below the union bottom (line 2), never covering line 2.
    const wrappedUnion = { left: 20, top: 40, right: 400, bottom: 72, width: 380, height: 32 };
    const belowPos = computeMeasuredPopoverPosition({
      containerRect,
      anchorRect: wrappedUnion,
      popoverSize: { width: 320, height: 140 },
      bottomInsetPx: 64,
    });
    expect(belowPos.placement).toBe('below');
    expect(belowPos.top).toBe(72 + 5);

    // Respects Capsule bottom inset safe area (600 - 80 - 8 = 512).
    const nearCapsule = { left: 20, top: 420, right: 180, bottom: 436, width: 160, height: 16 };
    const safePos = computeMeasuredPopoverPosition({
      containerRect,
      anchorRect: nearCapsule,
      popoverSize: { width: 320, height: 100 },
      bottomInsetPx: 80,
    });
    expect(safePos.placement).toBe('above');
    expect(safePos.top + 100).toBeLessThanOrEqual(600 - 80 - 8);
  });

  it('#5828 SC-06: renders distinct Directory badge, cached preview, and Open folder action', async () => {
    const fileOps = makeFileOps();
    const registry = new TerminalReferenceRegistry();
    registry.register(filesReferenceContribution);
    const engine = new TerminalReferenceEngine({
      scope: makeScope(),
      registry,
      services: { fileOps },
    });
    const presentation = new ReferencePresentationController(engine.store);
    const onOpenWorkspace = vi.fn();

    const dirLine = makeLine('Inspect src/deep/');
    engine.scanLines([dirLine], 'live', 'visible');
    await waitFor(() => expect(engine.store.findHit(dirLine, 10)).not.toBeNull());
    const hit = engine.store.findHit(dirLine, 10)!;
    presentation.openPickerFromHit(
      { ...hit, anchorRect: { left: 10, top: 20, right: 120, bottom: 36, width: 110, height: 16 } },
      'hover',
      true,
    );

    render(<HoverHarness engine={engine} presentation={presentation} onOpenWorkspace={onOpenWorkspace} />);
    expect(screen.getByTestId('terminal-reference-picker')).toHaveAttribute('data-entry-kind', 'directory');
    expect(screen.getByTestId('terminal-reference-entry-badge')).toHaveTextContent('Directory');

    fireEvent.click(screen.getByTestId('terminal-reference-option-files'));
    await waitFor(() => expect(screen.getByTestId('reference-files-dir-preview')).toBeInTheDocument());
    expect(screen.getByTestId('reference-view-files')).toHaveAttribute('data-entry-kind', 'directory');
    expect(screen.getByTestId('reference-files-dir-preview')).toHaveTextContent('target.py');
    expect(screen.getByTestId('reference-files-open')).toHaveTextContent('Open folder');

    fireEvent.click(screen.getByTestId('reference-files-open'));
    expect(onOpenWorkspace).toHaveBeenCalledWith({
      capabilityId: 'files',
      resourceId: 'src/deep',
      entryKind: 'directory',
      resolved: true,
    });
  });
});
