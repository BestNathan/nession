import { describe, expect, it, vi } from 'vitest'
import { WorkspaceController } from '../../controller'
import type { ToolResult } from '@/platform/mcp-apps/bridge'

const args = { agent_id: 'a', name: 'build', expected_instance_id: 'i' }
const snapshot = (text: string): ToolResult => ({
  content: [],
  structuredContent: {
    agent_id: 'a', name: 'build', instance_id: 'i', snapshot_id: text,
    captured_at: '2026-12-18T00:00:00Z', rows: 24, cols: 80,
    text: { screen: text, history: '', history_omitted: false },
  },
})
const fail = (text: string): ToolResult => ({ isError: true, content: [{ type: 'text', text }] })

describe('read-only MCP Workspace', () => {
  it('retains an atomic snapshot after error, stops on instance conflict and discards state on teardown', async () => {
    const call = vi.fn()
      .mockResolvedValueOnce(snapshot('next'))
      .mockResolvedValueOnce(fail('timeout'))
      .mockResolvedValueOnce(fail('conflict: instance replaced'))
    const state = new WorkspaceController('session-capture', call, vi.fn())
    state.input({ ...args, link_id: 'host-connection', unknown: 'outer input', history_lines: 12 })
    state.result(snapshot('initial'))
    state.refresh(200)
    state.refresh()
    expect(call).toHaveBeenCalledTimes(1)
    expect(call).toHaveBeenCalledWith('nession_agent_session_capture', { ...args, mode: 'both', history_lines: 200 })
    await vi.waitFor(() => expect(state.current.pending).toBe(false))
    const latest = state.current.data
    state.refresh()
    await vi.waitFor(() => expect(state.current.error).toBe('timeout'))
    expect(state.current.data).toBe(latest)
    state.refresh()
    await vi.waitFor(() => expect(state.current.stopped).toBe(true))
    state.refresh()
    expect(call).toHaveBeenCalledTimes(3)
    state.teardown()
    expect(state.active).toBe(false)
    expect(state.current.data).toBeUndefined()
  })

  it('ignores responses after a different initial scope or popped navigation', async () => {
    let reply: (value: ToolResult) => void = () => {}
    const call = vi.fn(() => new Promise<ToolResult>(resolve => { reply = resolve }))
    const state = new WorkspaceController('agent-list', call, vi.fn())
    state.input({})
    state.result({ content: [], structuredContent: { agents: [] } })
    const parent = state.current
    state.navigate('session-capture', args)
    expect(state.canBack).toBe(true)
    state.back()
    reply(snapshot('old'))
    await Promise.resolve()
    expect(state.current).toBe(parent)
    state.navigate('session-capture', args)
    state.input({})
    state.result({ content: [], structuredContent: { agents: [] } })
    reply(snapshot('superseded'))
    await Promise.resolve()
    expect(state.current.data?.kind).toBe('agent-list')
    expect(state.canBack).toBe(false)
  })

  it('rejects unsafe initial capture scope and unavailable list scope', () => {
    const state = new WorkspaceController('session-capture', vi.fn(), vi.fn())
    state.input({ ...args, expected_instance_id: 'other' })
    state.result(snapshot('wrong'))
    expect(state.current.stopped).toBe(true)
    expect(state.current.data).toBeUndefined()
    const list = new WorkspaceController('session-list', vi.fn(), vi.fn())
    list.input({ agent_id: 'b' })
    list.result({ content: [], structuredContent: { sessions: [{ session_id: 'a:build' }] } })
    expect(list.current.error).toContain('scope')
  })

  it('decodes chrome-auth status including local_setup_required and pending handoff', () => {
    const state = new WorkspaceController('chrome-auth', vi.fn(), vi.fn())
    state.input({ agent_id: 'a', chrome_id: 'chr-1', expected_instance_id: 'inst-1' })
    state.result({
      content: [],
      structuredContent: {
        outcome: 'ok',
        agent_id: 'a',
        chrome_id: 'chr-1',
        instance_id: 'inst-1',
        remote_control: {
          supported: true,
          opt_in_enabled: true,
          chrome_permissions_ready: false,
          default_profile: false,
          readiness: 'local_setup_required',
          policy_revision: 1,
          active_policy_count: 0,
          pending_request_count: 1,
          owned_tab_count: 0,
        },
        policies: [],
        requests: [{
          auth_request_id: 'req-1',
          nonce: 'n-1',
          principal_id: 'owner-1',
          agent_id: 'a',
          chrome_id: 'chr-1',
          instance_id: 'inst-1',
          origin: 'https://fixture.example',
          purpose: 'Read dashboard',
          scope: 'read_and_navigate',
          task_id: 'task-1',
          status: 'pending',
          policy_revision: 1,
          created_at_ms: 1,
          expires_at_ms: 2,
          handoff_url_path: '/workspace?tool=chrome&chrome_id=chr-1&auth_request_id=req-1',
        }],
        audit: [],
      },
    })
    expect(state.current.error).toBeUndefined()
    expect(state.current.data?.kind).toBe('chrome-auth')
    if (state.current.data?.kind === 'chrome-auth') {
      expect(state.current.data.status.remote_control?.readiness).toBe('local_setup_required')
      expect(state.current.data.status.requests[0]?.handoff_url_path).toContain('auth_request_id=req-1')
    }
  })
})
