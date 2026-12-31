import { describe, expect, it, vi } from 'vitest'
import { WorkspaceController } from '../../controller'
import { chromeArguments, decodeChrome, isChromeEntry } from '../../chrome'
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

  it('decodes chrome-auth status including local_setup_required and domain allowlist', () => {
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
          domain_allowlist_enabled: true,
          allowed_domains: ['github.com'],
          owned_tab_count: 0,
        },
      },
    })
    expect(state.current.error).toBeUndefined()
    expect(state.current.data?.kind).toBe('chrome-auth')
    if (state.current.data?.kind === 'chrome-auth') {
      expect(state.current.data.status.remote_control?.readiness).toBe('local_setup_required')
      expect(state.current.data.status.remote_control?.domain_allowlist_enabled).toBe(true)
      expect(state.current.data.status.remote_control?.allowed_domains).toEqual(['github.com'])
    }
  })

  it('covers chromeArguments, decodeChrome list/tabs/view/error, and controller frame authorization', async () => {
    expect(isChromeEntry('chrome-list')).toBe(true)
    expect(isChromeEntry('agent-list')).toBe(false)
    expect(chromeArguments('chrome-list', { agent_id: 'a', extra: 1 })).toEqual({ agent_id: 'a' })
    expect(chromeArguments('chrome-tabs', { agent_id: 'a', chrome_id: 'c', expected_instance_id: 'i' })).toEqual({
      agent_id: 'a', chrome_id: 'c', expected_instance_id: 'i',
    })
    expect(chromeArguments('chrome-view', { agent_id: 'a', chrome_id: 'c', expected_instance_id: 'i', tab_id: 't', full_page: true })).toEqual({
      agent_id: 'a', chrome_id: 'c', expected_instance_id: 'i', tab_id: 't', full_page: true,
    })

    const listData = decodeChrome(
      'chrome-list',
      { outcome: 'ok', agent_id: 'a', instances: [{ agent_id: 'a', chrome_id: 'c' }] },
      { content: [] },
      { agent_id: 'a' },
    )
    expect(listData.kind).toBe('chrome-list')

    const tabsResult: ToolResult = {
      content: [],
      structuredContent: {
        outcome: 'ok',
        agent_id: 'a',
        chrome_id: 'c',
        instance_id: 'i',
        tabs: [{ handle: { chrome_id: 'c', instance_id: 'i', tab_id: 't' }, document_epoch: 2 }],
      },
    }
    const tabsData = decodeChrome('chrome-tabs', tabsResult.structuredContent as Record<string, unknown>, tabsResult, {
      agent_id: 'a', chrome_id: 'c', expected_instance_id: 'i',
    })
    expect(tabsData.kind).toBe('chrome-tabs')

    // Valid 1x1 PNG header bytes encoded as base64 (exact byte_length = 68? compute from atob).
    const pngB64 = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII='
    const pngLen = atob(pngB64).length
    const viewResult: ToolResult = {
      content: [{ type: 'image', mimeType: 'image/png', data: pngB64 }],
      structuredContent: {
        outcome: 'ok',
        agent_id: 'a',
        handle: { chrome_id: 'c', instance_id: 'i', tab_id: 't' },
        document_epoch: 2,
        mime_type: 'image/png',
        width_px: 1,
        height_px: 1,
        byte_length: pngLen,
      },
    }
    const viewData = decodeChrome('chrome-view', viewResult.structuredContent as Record<string, unknown>, viewResult, {
      agent_id: 'a', chrome_id: 'c', expected_instance_id: 'i', tab_id: 't', document_epoch: 2,
    })
    expect(viewData.kind).toBe('chrome-view')

    expect(() => decodeChrome('chrome-list', { outcome: 'ok', agent_id: 'other' }, { content: [] }, { agent_id: 'a' }))
      .toThrow('Chrome scope is unavailable.')
    expect(() => decodeChrome('chrome-list', { outcome: 'denied', agent_id: 'a' }, { content: [] }, { agent_id: 'a' }))
      .toThrow('Chrome scope is unavailable.')
    expect(() => decodeChrome('chrome-view', {
      outcome: 'ok', agent_id: 'a', handle: { chrome_id: 'c', instance_id: 'i', tab_id: 't' }, document_epoch: 2,
      mime_type: 'image/png', width_px: 1, height_px: 1, byte_length: pngLen,
    }, { content: [] }, { agent_id: 'a', chrome_id: 'c', expected_instance_id: 'i', tab_id: 't', document_epoch: 2 }))
      .toThrow('The host did not deliver the declared PNG image.')

    const call = vi.fn()
      .mockResolvedValueOnce(tabsResult)
      .mockResolvedValueOnce(tabsResult)
      .mockRejectedValueOnce(new Error('network down'))
    const ctrl = new WorkspaceController('chrome-view', call, vi.fn())
    ctrl.input({ agent_id: 'a', chrome_id: 'c', expected_instance_id: 'i', tab_id: 't', document_epoch: 2 })
    ctrl.result(viewResult)
    expect(await ctrl.frameAuthorized(ctrl.current, 2)).toBe(true)
    expect(await ctrl.frameAuthorized(ctrl.current, 9)).toBe(false)
    ctrl.invalidateFrame(ctrl.current, 'Revoked')
    expect(ctrl.current.error).toBe('Revoked')
    expect(ctrl.current.data).toBeUndefined()
    ctrl.refresh()
    await vi.waitFor(() => expect(ctrl.current.error).toBe('network down'))
    ctrl.error('Manual failure')
    expect(ctrl.current.error).toBe('Manual failure')
  })
})
