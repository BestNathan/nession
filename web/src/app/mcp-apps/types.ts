import { validPng } from './png'
import { chromeArguments, isChromeEntry, decodeChrome, type ChromeData, type ChromeEntry } from './chrome'
import type { SessionInventoryItem, SessionSnapshot } from '@/product/session/observationTypes'
import type { WebAgentInfo } from '@/generated/protocol/core/server-agent-list/v1'
import type { ToolResult, ToolArguments } from '@/platform/mcp-apps/bridge'

export type Entry = ChromeEntry | 'agent-list' | 'session-list' | 'session-capture'
export const tools: Record<Entry, string> = {
  'chrome-list': 'nession_chrome_list',
  'chrome-tabs': 'nession_chrome_tabs',
  'chrome-view': 'nession_chrome_screenshot',
  'chrome-auth': 'nession_chrome_auth_status',

  'agent-list': 'nession_server_list_agents',
  'session-list': 'nession_agent_list_sessions',
  'session-capture': 'nession_agent_session_capture',
}

const inputFields: Record<Exclude<Entry, ChromeEntry>, readonly string[]> = {
  'agent-list': [],
  'session-list': ['agent_id'],
  'session-capture': ['agent_id', 'name', 'expected_instance_id', 'mode', 'history_lines'],
}

export function appToolInput(kind: Entry, args: ToolArguments): ToolArguments {
  // The Host owns connection selection. Its initial input may include fields
  // outside the original tool's business schema.
  if (isChromeEntry(kind)) {return chromeArguments(kind, args)}
  return Object.fromEntries(inputFields[kind].filter(key => Object.prototype.hasOwnProperty.call(args, key)).map(key => [key, args[key]]))
}

export type Data = ChromeData
  | { kind: 'agent-list'; agents: WebAgentInfo[] }
  | { kind: 'session-list'; sessions: SessionInventoryItem[]; stale_agents: string[] }
  | { kind: 'session-capture'; capture: SessionSnapshot; png?: string }

const isObject = (value: unknown): value is Record<string, unknown> =>
  typeof value === 'object' && value !== null && !Array.isArray(value)

export function decode(kind: Entry, result: ToolResult, args: ToolArguments): Data {
  if (result.isError) {
    const text = result.content.find(block => block.type === 'text')
    throw toolFailure(text?.text ?? 'Tool unavailable.')
  }
  const value = result.structuredContent
  if (!isObject(value)) {
    throw new Error('Tool result is unavailable.')
  }
  if (kind === 'chrome-list' || kind === 'chrome-tabs' || kind === 'chrome-view' || kind === 'chrome-auth') {
    return decodeChrome(kind, value, result, args)
  }
  if (kind === 'agent-list' && Array.isArray(value.agents)) {
    return { kind, agents: value.agents as WebAgentInfo[] }
  }
  if (kind === 'session-list' && typeof args.agent_id === 'string' && Array.isArray(value.sessions)) {
    const sessions = value.sessions as SessionInventoryItem[]
    if (sessions.some(session => !session.session_id?.startsWith(`${args.agent_id}:`))) {
      throw new Error('Unexpected Session scope.')
    }
    return { kind, sessions, stale_agents: Array.isArray(value.stale_agents) ? value.stale_agents as string[] : [] }
  }
  if (kind === 'session-capture') {
    return decodeCapture(value, result, args)
  }
  throw new Error('Tool result does not match the requested scope or format.')
}


function decodeCapture(value: Record<string, unknown>, result: ToolResult, args: ToolArguments): Data {
  if (typeof args.agent_id !== 'string' || typeof args.name !== 'string' ||
      typeof args.expected_instance_id !== 'string' || !args.expected_instance_id ||
      value.agent_id !== args.agent_id || value.name !== args.name ||
      value.instance_id !== args.expected_instance_id || typeof value.snapshot_id !== 'string' ||
      typeof value.captured_at !== 'string' || typeof value.rows !== 'number' || typeof value.cols !== 'number') {
    throw new Error('Tool result does not match the requested scope or format.')
  }
  const capture = value as unknown as SessionSnapshot
  const image = result.content.find(block => block.type === 'image' && block.mimeType === 'image/png')
  const png = image?.type === 'image' && capture.image && validPng(image.data, capture.image)
    ? `data:image/png;base64,${image.data}` : undefined
  return { kind: 'session-capture', capture, png }
}
function toolFailure(text: string): Error {
  try {
    const response: unknown = JSON.parse(text)
    if (isObject(response) && isObject(response.error) && typeof response.error.message === 'string') {
      return new Error(`${String(response.error.kind ?? 'error')}: ${response.error.message}`)
    }
  } catch {
    // Some hosts return a plain error string instead of the MCP JSON text.
  }
  return new Error(text)
}
