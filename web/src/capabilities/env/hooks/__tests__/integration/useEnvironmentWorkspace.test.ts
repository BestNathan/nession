import { describe, it, expect, vi, beforeEach } from 'vitest';
import { renderHook, act, waitFor } from '@testing-library/react';
import type { EnvFileInfo, EnvWriteResponse } from '@/types';

const envApi = vi.hoisted(() => ({
  listEnvFiles: vi.fn(),
  writeEnvFile: vi.fn(),
  deleteEnvFile: vi.fn(),
  markProfileChanged: vi.fn(),
  subscribeProfileChanges: vi.fn(() => () => {}),
}));

const bindingHook = vi.hoisted(() => ({
  useSessionEnvBinding: vi.fn(),
}));

vi.mock('@/capabilities/env/hooks/useSessionEnvBinding', () => bindingHook);

vi.mock('@/capabilities/env/envApi', () => ({ envApi }));

vi.mock('sonner', () => ({
  toast: { success: vi.fn(), error: vi.fn(), warning: vi.fn() },
}));

import { toast } from 'sonner';
import { useEnvironmentWorkspace } from '@/capabilities/env/hooks/useEnvironmentWorkspace';

function info(name: string, overrides: Partial<EnvFileInfo> = {}): EnvFileInfo {
  return { name, source: 'server', size: 5, modified: 0, var_count: 2, ...overrides };
}

const A_REF = { name: 'a.env', source: 'server' as const };
const B_REF = { name: 'b.env', source: 'server' as const };

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((done) => { resolve = done; });
  return { promise, resolve };
}

function bindingResponse(
  overrides: {
    success?: boolean;
    revision?: number;
    profileNames?: string[];
    status?: string;
    error?: string;
  } = {},
) {
  const refs = (overrides.profileNames ?? ['a.env']).map((name) => ({
    name,
    source: 'server' as const,
  }));
  return {
    success: overrides.success ?? true,
    binding: {
      session_id: 's1',
      desired_revision: overrides.revision ?? 1,
      desired_profiles: refs.map((profile) => ({
        profile,
        phase: 'attach',
        outdated: false,
      })),
      observed: {
        applied_revision: overrides.revision ?? 1,
        status: overrides.status ?? 'in_sync',
        profiles: refs,
        managed_keys: ['A'],
      },
    },
    warnings: [] as string[],
    error: overrides.error,
  };
}

describe('useEnvironmentWorkspace', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    envApi.listEnvFiles.mockResolvedValue({ files: [info('a.env'), info('b.env')] });
    envApi.writeEnvFile.mockResolvedValue({ success: true } as EnvWriteResponse);
    bindingHook.useSessionEnvBinding.mockReturnValue({
      ...bindingResponse(),
      loading: false,
      pending: false,
      refresh: vi.fn(),
      replace: vi.fn(async () => bindingResponse()),
      reapply: vi.fn(async () => bindingResponse()),
    });
    envApi.deleteEnvFile.mockResolvedValue({ success: true });
  });

  it('derives the selected profile from the list, robust across refreshes', async () => {
    const { result } = renderHook(() => useEnvironmentWorkspace('s1'));
    await waitFor(() => expect(result.current.profiles.profiles).toHaveLength(2));
    act(() => result.current.screen.selectProfile(info('a.env')));
    expect(result.current.selectedProfile?.name).toBe('a.env');

    // A refresh that returns fresh objects keeps the same selection.
    envApi.listEnvFiles.mockResolvedValue({ files: [info('a.env'), info('b.env')] });
    await act(async () => {
      await result.current.profiles.refresh();
    });
    expect(result.current.selectedProfile?.name).toBe('a.env');
  });

  it('a Session switch resets the screen', async () => {
    const { result, rerender } = renderHook(
      ({ sessionId }: { sessionId: string | null }) => useEnvironmentWorkspace(sessionId),
      { initialProps: { sessionId: 's1' as string | null } },
    );
    await waitFor(() => expect(result.current.profiles.profiles).toHaveLength(2));
    act(() => result.current.screen.selectProfile(info('a.env')));
    expect(result.current.selectedProfile).not.toBeNull();

    rerender({ sessionId: 's2' });
    expect(result.current.screen.selectedKey).toBeNull();
    expect(result.current.selectedProfile).toBeNull();
  });

  it('a successful save toasts, refreshes, and closes Edit onto the saved profile', async () => {
    const { result } = renderHook(() => useEnvironmentWorkspace(null));
    await waitFor(() => expect(result.current.profiles.profiles).toHaveLength(2));
    act(() => result.current.screen.startNew());

    let resp: EnvWriteResponse | undefined;
    await act(async () => {
      resp = await result.current.save({
        ref: { name: 'new.env', source: 'server' },
        content: 'A=1\n',
        overwrite: false,
        force: false,
      });
    });
    expect(resp?.success).toBe(true);
    expect(envApi.writeEnvFile).toHaveBeenCalledWith(
      { name: 'new.env', source: 'server' },
      'A=1\n',
      false,
      false,
    );
    expect(toast.success).toHaveBeenCalledWith('Saved new.env');
    expect(result.current.screen.editor).toBeNull();
    expect(result.current.screen.selectedKey).toBe('server::new.env');
  });

  it('re-source errors from a successful save surface as warnings', async () => {
    envApi.writeEnvFile.mockResolvedValue({
      success: true,
      re_source_errors: ['api: shell rejected export'],
    } as EnvWriteResponse);
    const { result } = renderHook(() => useEnvironmentWorkspace(null));
    await waitFor(() => expect(result.current.profiles.profiles).toHaveLength(2));
    await act(async () => {
      await result.current.save({
        ref: { name: 'a.env', source: 'server' },
        content: 'A=1\n',
        overwrite: true,
        force: true,
      });
    });
    expect(toast.warning).toHaveBeenCalledWith('api: shell rejected export');
  });

  it('a failed save is handed back untouched for the Replace/impact chain', async () => {
    envApi.writeEnvFile.mockResolvedValue({ success: false, exists: true } as EnvWriteResponse);
    const { result } = renderHook(() => useEnvironmentWorkspace(null));
    await waitFor(() => expect(result.current.profiles.profiles).toHaveLength(2));
    act(() => result.current.screen.startNew());

    let resp: EnvWriteResponse | undefined;
    await act(async () => {
      resp = await result.current.save({
        ref: { name: 'a.env', source: 'server' },
        content: 'A=1\n',
        overwrite: false,
        force: false,
      });
    });
    expect(resp?.exists).toBe(true);
    // The editor stays open and nothing is toasted — the chain continues.
    expect(result.current.screen.editor).not.toBeNull();
    expect(toast.success).not.toHaveBeenCalled();
  });

  it('delete toasts, clears the selection, and refreshes', async () => {
    const { result } = renderHook(() => useEnvironmentWorkspace(null));
    await waitFor(() => expect(result.current.profiles.profiles).toHaveLength(2));
    act(() => result.current.screen.selectProfile(info('a.env')));

    await act(async () => {
      await result.current.deleteProfile(info('a.env'));
    });
    expect(envApi.deleteEnvFile).toHaveBeenCalledWith({
      name: 'a.env',
      source: 'server',
      agent_id: undefined,
    });
    expect(toast.success).toHaveBeenCalledWith('Deleted a.env');
    expect(result.current.screen.selectedKey).toBeNull();
  });

  it('a failed delete toasts the error and keeps the profile selected', async () => {
    envApi.deleteEnvFile.mockResolvedValue({ success: false, error: 'in use' });
    const { result } = renderHook(() => useEnvironmentWorkspace(null));
    await waitFor(() => expect(result.current.profiles.profiles).toHaveLength(2));
    act(() => result.current.screen.selectProfile(info('a.env')));

    await act(async () => {
      await result.current.deleteProfile(info('a.env'));
    });
    expect(toast.error).toHaveBeenCalledWith('in use');
    expect(result.current.screen.selectedKey).toBe('server::a.env');
  });

  it('an import refreshes and selects the imported profile', async () => {
    const { result } = renderHook(() => useEnvironmentWorkspace(null));
    await waitFor(() => expect(result.current.profiles.profiles).toHaveLength(2));
    act(() => result.current.openImport());
    expect(result.current.importOpen).toBe(true);

    envApi.listEnvFiles.mockResolvedValue({
      files: [info('a.env'), info('b.env'), info('imported.env')],
    });
    await act(async () => {
      result.current.onImported({ name: 'imported.env', source: 'server' });
      await Promise.resolve();
    });
    await waitFor(() => expect(result.current.screen.selectedKey).toBe('server::imported.env'));
    expect(toast.success).toHaveBeenCalledWith('Imported imported.env');
  });

  it('opens the draft from the live ordered binding', async () => {
    const { result } = renderHook(() => useEnvironmentWorkspace('s1'));
    await waitFor(() => expect(result.current.profiles.profiles).toHaveLength(2));
    act(() => result.current.startBindingDraft());
    expect(result.current.screen.view).toBe('draft');
    expect(result.current.screen.draft).toEqual([A_REF]);
    expect(result.current.screen.draftBaseline).toEqual([A_REF]);
  });

  it('applies one replace-whole request and returns to the Session view', async () => {
    const replace = vi.fn(async () =>
      bindingResponse({
        revision: 2,
        profileNames: ['b.env', 'a.env'],
        status: 'pending_shell',
      }),
    );
    bindingHook.useSessionEnvBinding.mockReturnValue({
      ...bindingResponse(),
      loading: false,
      pending: false,
      refresh: vi.fn(),
      replace,
      reapply: vi.fn(async () => bindingResponse()),
    });
    const { result } = renderHook(() => useEnvironmentWorkspace('s1'));
    await waitFor(() => expect(result.current.profiles.profiles).toHaveLength(2));
    act(() => result.current.startBindingDraft());

    const next = [
      { name: 'b.env', source: 'server' as const },
      A_REF,
    ];
    await act(async () => {
      await result.current.applyBinding(next);
    });

    expect(replace).toHaveBeenCalledTimes(1);
    expect(replace).toHaveBeenCalledWith(next, 1);
    expect(result.current.screen.view).toBe('session');
    expect(result.current.screen.draft).toBeNull();
  });

  it('reapplies the desired profiles explicitly', async () => {
    const reapply = vi.fn(async () => bindingResponse());
    bindingHook.useSessionEnvBinding.mockReturnValue({
      ...bindingResponse(),
      loading: false,
      pending: false,
      refresh: vi.fn(),
      replace: vi.fn(async () => bindingResponse()),
      reapply,
    });
    const { result } = renderHook(() => useEnvironmentWorkspace('s1'));
    await waitFor(() => expect(result.current.profiles.profiles).toHaveLength(2));

    await act(async () => {
      await result.current.reapplyBinding();
    });
    expect(reapply).toHaveBeenCalledTimes(1);
  });
  it('re-reads the binding after a revision conflict instead of retrying blindly', async () => {
    const refresh = vi.fn(async () => bindingResponse());
    const replace = vi.fn(async () => ({
      success: false,
      binding: null,
      warnings: [],
      error: 'revision_conflict: expected revision 1, but the Session binding is now at revision 2',
      refusal: 'revision_conflict' as const,
    }));
    bindingHook.useSessionEnvBinding.mockReturnValue({
      ...bindingResponse(),
      loading: false,
      pending: false,
      refresh,
      replace,
      reapply: vi.fn(async () => bindingResponse()),
    });
    const { result } = renderHook(() => useEnvironmentWorkspace('s1'));
    await waitFor(() => expect(result.current.profiles.profiles).toHaveLength(2));
    act(() => result.current.startBindingDraft());

    await act(async () => {
      await result.current.applyBinding([A_REF]);
    });

    expect(replace).toHaveBeenCalledTimes(1);
    expect(refresh).toHaveBeenCalledTimes(1);
    expect(toast.error).toHaveBeenCalledWith(
      expect.stringContaining('revision_conflict'),
    );
    // The draft stays open: the caller sees the conflict and can retry with
    // the re-read revision.
    expect(result.current.screen.view).toBe('draft');
  });
  it('preserves Session B dirty draft when Session A binding Apply finishes late (#3444)', async () => {
    const delayed = deferred<ReturnType<typeof bindingResponse>>();
    const replace = vi.fn(() => delayed.promise);
    bindingHook.useSessionEnvBinding.mockReturnValue({
      ...bindingResponse(),
      loading: false,
      pending: false,
      refresh: vi.fn(),
      replace,
      reapply: vi.fn(async () => bindingResponse()),
    });

    const { result, rerender } = renderHook(
      ({ sessionId }: { sessionId: string | null }) => useEnvironmentWorkspace(sessionId),
      { initialProps: { sessionId: 'session-a' as string | null } },
    );
    await waitFor(() => expect(result.current.profiles.profiles).toHaveLength(2));
    act(() => {
      result.current.startBindingDraft();
      result.current.screen.setDraftRefs([B_REF]);
    });

    let pending!: Promise<boolean>;
    act(() => { pending = result.current.applyBinding([B_REF]); });
    expect(replace).toHaveBeenCalledWith([B_REF], 1);
    rerender({ sessionId: 'session-b' });
    act(() => {
      result.current.startBindingDraft();
      result.current.screen.setDraftRefs([B_REF]);
    });
    expect(result.current.screen.view).toBe('draft');
    expect(result.current.screen.dirty).toBe(true);

    let accepted = true;
    await act(async () => {
      delayed.resolve({ ...bindingResponse(), warnings: ['A-only late warning'] });
      accepted = await pending;
    });
    expect(accepted).toBe(false);
    expect(result.current.screen.view).toBe('draft');
    expect(result.current.screen.draft).toEqual([B_REF]);
    expect(result.current.screen.dirty).toBe(true);
    expect(toast.warning).not.toHaveBeenCalled();
    expect(toast.error).not.toHaveBeenCalled();
  });

  it('does not let a stale A→B→A binding completion close the new A draft (#3444)', async () => {
    const delayed = deferred<ReturnType<typeof bindingResponse>>();
    bindingHook.useSessionEnvBinding.mockReturnValue({
      ...bindingResponse(),
      loading: false,
      pending: false,
      refresh: vi.fn(),
      replace: vi.fn(() => delayed.promise),
      reapply: vi.fn(async () => bindingResponse()),
    });

    const { result, rerender } = renderHook(
      ({ sessionId }: { sessionId: string | null }) => useEnvironmentWorkspace(sessionId),
      { initialProps: { sessionId: 'session-a' as string | null } },
    );
    await waitFor(() => expect(result.current.profiles.profiles).toHaveLength(2));
    act(() => {
      result.current.startBindingDraft();
      result.current.screen.setDraftRefs([B_REF]);
    });

    let pending!: Promise<boolean>;
    act(() => { pending = result.current.applyBinding([B_REF]); });
    rerender({ sessionId: 'session-b' });
    rerender({ sessionId: 'session-a' });
    act(() => {
      result.current.startBindingDraft();
      result.current.screen.setDraftRefs([B_REF]);
    });
    expect(result.current.screen.dirty).toBe(true);

    let accepted = true;
    await act(async () => {
      delayed.resolve({ ...bindingResponse(), warnings: ['old A warning'] });
      accepted = await pending;
    });
    expect(accepted).toBe(false);
    expect(result.current.screen.view).toBe('draft');
    expect(result.current.screen.draft).toEqual([B_REF]);
    expect(result.current.screen.dirty).toBe(true);
    expect(toast.warning).not.toHaveBeenCalled();
  });

  it('does not apply Session A late save/delete feedback or navigation to B (#3444)', async () => {
    const oldSave = deferred<EnvWriteResponse>();
    envApi.writeEnvFile.mockReturnValueOnce(oldSave.promise);
    const { result, rerender } = renderHook(
      ({ sessionId }: { sessionId: string | null }) => useEnvironmentWorkspace(sessionId),
      { initialProps: { sessionId: 'session-a' as string | null } },
    );
    await waitFor(() => expect(result.current.profiles.profiles).toHaveLength(2));
    act(() => result.current.screen.startNew());
    let saving!: Promise<EnvWriteResponse>;
    act(() => {
      saving = result.current.save({
        ref: { name: 'a.env', source: 'server' },
        content: 'A=1\\n', overwrite: true, force: false,
      });
    });
    rerender({ sessionId: 'session-b' });
    act(() => {
      result.current.startBindingDraft();
      result.current.screen.setDraftRefs([B_REF]);
    });
    await act(async () => {
      oldSave.resolve({ success: true });
      await saving;
    });
    expect(result.current.screen.view).toBe('draft');
    expect(result.current.screen.dirty).toBe(true);
    expect(toast.success).not.toHaveBeenCalled();
    expect(envApi.listEnvFiles).toHaveBeenCalledTimes(1);

    const oldDelete = deferred<{ success: boolean; error?: string }>();
    envApi.deleteEnvFile.mockReturnValueOnce(oldDelete.promise);
    let deleting!: Promise<void>;
    act(() => { deleting = result.current.deleteProfile(info('a.env')); });
    rerender({ sessionId: 'session-c' });
    act(() => {
      result.current.startBindingDraft();
      result.current.screen.setDraftRefs([B_REF]);
    });
    await act(async () => {
      oldDelete.resolve({ success: false, error: 'A-only failure' });
      await deleting;
    });
    expect(result.current.screen.view).toBe('draft');
    expect(result.current.screen.dirty).toBe(true);
    expect(toast.error).not.toHaveBeenCalled();
  });

  it('ignores the stale import list completion when B has an editor (#3444)', async () => {
    const delayed = deferred<{ files: EnvFileInfo[] }>();
    const { result, rerender } = renderHook(
      ({ sessionId }: { sessionId: string | null }) => useEnvironmentWorkspace(sessionId),
      { initialProps: { sessionId: 'session-a' as string | null } },
    );
    await waitFor(() => expect(result.current.profiles.profiles).toHaveLength(2));
    envApi.listEnvFiles.mockReturnValueOnce(delayed.promise);
    act(() => result.current.onImported(A_REF));
    rerender({ sessionId: 'session-b' });
    act(() => result.current.screen.startNew());
    await act(async () => {
      delayed.resolve({ files: [info('a.env'), info('b.env')] });
      await Promise.resolve();
    });
    expect(result.current.screen.editor).toEqual({ kind: 'new' });
    expect(result.current.screen.selectedKey).toBeNull();
  });

  it('ignores an A-owned Import callback invoked after A→B→A without mutating the new editor', async () => {
    const { result, rerender } = renderHook(
      ({ sessionId }: { sessionId: string | null }) => useEnvironmentWorkspace(sessionId),
      { initialProps: { sessionId: 'session-a' as string | null } },
    );
    await waitFor(() => expect(result.current.profiles.profiles).toHaveLength(2));
    const staleImport = result.current.onImported;
    rerender({ sessionId: 'session-b' });
    rerender({ sessionId: 'session-a' });
    act(() => result.current.screen.startNew());
    const calls = envApi.listEnvFiles.mock.calls.length;

    act(() => staleImport(A_REF));
    expect(result.current.screen.editor).toEqual({ kind: 'new' });
    expect(result.current.screen.selectedKey).toBeNull();
    expect(envApi.listEnvFiles).toHaveBeenCalledTimes(calls);
    expect(toast.success).not.toHaveBeenCalled();
  });

  it('suppresses stale Session A reapply feedback without blocking B', async () => {
    const delayed = deferred<ReturnType<typeof bindingResponse>>();
    bindingHook.useSessionEnvBinding.mockReturnValue({
      ...bindingResponse(),
      loading: false, pending: false,
      refresh: vi.fn(),
      replace: vi.fn(async () => bindingResponse()),
      reapply: vi.fn(() => delayed.promise),
    });
    const { result, rerender } = renderHook(
      ({ sessionId }: { sessionId: string | null }) => useEnvironmentWorkspace(sessionId),
      { initialProps: { sessionId: 'session-a' as string | null } },
    );
    let pending!: Promise<boolean>;
    act(() => { pending = result.current.reapplyBinding(); });
    rerender({ sessionId: 'session-b' });
    act(() => result.current.screen.startNew());
    let accepted = true;
    await act(async () => {
      delayed.resolve({ ...bindingResponse({success: false, error: 'A failure'}),
        warnings: ['A-only warning'] });
      accepted = await pending;
    });
    expect(accepted).toBe(false);
    expect(result.current.screen.editor).toEqual({ kind: 'new' });
    expect(toast.error).not.toHaveBeenCalled();
    expect(toast.warning).not.toHaveBeenCalled();
  });

});
