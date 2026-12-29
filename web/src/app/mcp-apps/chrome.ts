import type { ChromeInstanceView } from '@/generated/protocol/chrome/list/v1'
import type { ChromeTabView } from '@/generated/protocol/chrome/tabs/v1'
import type { ChromeAuthStatusResponseV1 } from '@/generated/protocol/chrome/auth-status/v1'
import type { ToolArguments, ToolResult } from '@/platform/mcp-apps/bridge'
import { validPng } from './png'

export type ChromeEntry = 'chrome-list' | 'chrome-tabs' | 'chrome-view' | 'chrome-auth'
export type ChromeData =
  | { kind: 'chrome-list'; agent: string; instances: ChromeInstanceView[] }
  | { kind: 'chrome-tabs'; agent: string; tabs: ChromeTabView[] }
  | { kind: 'chrome-view'; png: string; width: number; height: number; epoch: number }
  | { kind: 'chrome-auth'; agent: string; status: ChromeAuthStatusResponseV1 }

export const chromeTitles: Record<ChromeEntry, string> = {
  'chrome-list': 'Chrome instances',
  'chrome-tabs': 'Authorized tabs',
  'chrome-view': 'Browser view',
  'chrome-auth': 'Browser authorization',
}

export function isChromeEntry(kind: string): kind is ChromeEntry {
  return kind === 'chrome-list' || kind === 'chrome-tabs' || kind === 'chrome-view' || kind === 'chrome-auth'
}

export function chromeArguments(kind: ChromeEntry, args: ToolArguments): ToolArguments {
  const scope = { agent_id: args.agent_id }
  if (kind === 'chrome-list') {return scope}
  const instance = { ...scope, chrome_id: args.chrome_id, expected_instance_id: args.expected_instance_id }
  if (kind === 'chrome-tabs' || kind === 'chrome-auth') {return instance}
  return { ...instance, tab_id: args.tab_id, full_page: args.full_page === true }
}

function decodeChromeAuth(agent: string, value: Record<string, unknown>, args: ToolArguments): ChromeData {
  const status = value as unknown as ChromeAuthStatusResponseV1
  const rc = status.remote_control
  const validRc = rc === null || rc === undefined || (
    typeof rc.readiness === 'string' &&
    typeof rc.owned_tab_count === 'number' &&
    typeof rc.domain_allowlist_enabled === 'boolean' &&
    Array.isArray(rc.allowed_domains)
  )
  if (status.chrome_id === args.chrome_id && typeof status.outcome === 'string' && validRc) {
    return { kind: 'chrome-auth', agent, status }
  }
  throw new Error('Chrome authorization status is unavailable.')
}

export function decodeChrome(kind: ChromeEntry, value: Record<string, unknown>, result: ToolResult, args: ToolArguments): ChromeData {
  const agent = args.agent_id
  if (typeof agent !== 'string' || !agent || value.agent_id !== agent) {
    throw new Error('Chrome scope is unavailable.')
  }
  if (kind === 'chrome-auth') {
    return decodeChromeAuth(agent, value, args)
  }
  if (value.outcome !== 'ok') {
    throw new Error('Chrome scope is unavailable.')
  }
  if (kind === 'chrome-list' && Array.isArray(value.instances)) {
    const instances = value.instances as ChromeInstanceView[]
    if (instances.every(item => item.agent_id === agent && typeof item.chrome_id === 'string')) {
      return { kind, agent, instances }
    }
  }
  if (kind === 'chrome-tabs' && Array.isArray(value.tabs) && value.chrome_id === args.chrome_id && value.instance_id === args.expected_instance_id) {
    const tabs = value.tabs as ChromeTabView[]
    if (tabs.every(tab => tab.handle.chrome_id === args.chrome_id && tab.handle.instance_id === args.expected_instance_id && typeof tab.handle.tab_id === 'string')) {
      return { kind, agent, tabs }
    }
  }
  if (kind === 'chrome-view') {return decodeFrame(value, result, args)}
  throw new Error('Chrome selection changed. Select the current tab again.')
}

function decodeFrame(value: Record<string, unknown>, result: ToolResult, args: ToolArguments): ChromeData {
  const handle = value.handle as ChromeTabView['handle'] | undefined
  if (handle && handle.chrome_id === args.chrome_id && handle.instance_id === args.expected_instance_id &&
      handle.tab_id === args.tab_id && typeof value.document_epoch === 'number' &&
      (args.document_epoch === undefined || value.document_epoch === args.document_epoch)) {
    const image = result.content.find(block => block.type === 'image')
    const { width_px, height_px, byte_length } = value
    if (image?.type === 'image' && image.mimeType === 'image/png' && value.mime_type === 'image/png' &&
        typeof width_px === 'number' && typeof height_px === 'number' && typeof byte_length === 'number' &&
        validPng(image.data, { width_px, height_px, byte_length }, 5_592_408)) {
      return { kind: 'chrome-view', png: `data:image/png;base64,${image.data}`, width: width_px, height: height_px, epoch: value.document_epoch }
    }
    throw new Error('The host did not deliver the declared PNG image.')
  }
  throw new Error('Chrome selection changed. Select the current tab again.')
}
