import { appToolInput, decode, tools, type Data, type Entry } from './types'
import type { ToolArguments, ToolResult } from '@/platform/mcp-apps/bridge'

export type View = {
  kind: Entry
  args: ToolArguments
  data?: Data
  pending: boolean
  error?: string
  stopped?: boolean
}

export class WorkspaceController {
  private stack: View[]
  private alive = true
  private initialPending = true

  constructor(
    entry: Entry,
    private readonly call: (name: string, args: ToolArguments) => Promise<ToolResult>,
    private readonly publish: () => void,
  ) {
    this.stack = [{ kind: entry, args: {}, pending: true }]
  }

  get current(): View { return this.stack[this.stack.length - 1] }
  get canBack(): boolean { return this.stack.length > 1 }
  get active(): boolean { return this.alive }

  input(args: ToolArguments) {
    if (!this.alive) {return}
    const kind = this.stack[0].kind
    this.stack = [{ kind, args: appToolInput(kind, args), pending: true }]
    this.initialPending = true
    this.publish()
  }

  result(result: ToolResult) {
    if (!this.alive || !this.initialPending) {return}
    this.initialPending = false
    this.accept(this.current, result)
  }

  error(message: string) {
    if (!this.alive) {return}
    this.initialPending = false
    this.current.pending = false
    this.current.error = message
    this.publish()
  }

  private accept(view: View, result: ToolResult) {
    try {
      view.data = decode(view.kind, result, view.args)
      view.error = undefined
    } catch (error) {
      view.error = error instanceof Error ? error.message : 'Tool unavailable.'
      // A conflict or not-found capture must never retarget implicitly.
      view.stopped = view.kind === 'session-capture' && /not.found|instance|scope/i.test(view.error)
    }
    view.pending = false
    this.publish()
  }

  private async load(view: View) {
    if (!this.alive || view.pending || view.stopped) {return}
    view.pending = true
    this.publish()
    try {
      const result = await this.call(tools[view.kind], view.args)
      if (this.alive && this.stack.includes(view)) {this.accept(view, result)}
    } catch (error) {
      if (this.alive && this.stack.includes(view)) {
        view.pending = false
        view.error = error instanceof Error ? error.message : 'Tool unavailable.'
        this.publish()
      }
    }
  }

  navigate(kind: Entry, args: ToolArguments) {
    if (!this.alive) {return}
    this.initialPending = false
    const view = { kind, args, pending: false }
    this.stack.push(view)
    void this.load(view)
  }

  back() {
    if (!this.alive || !this.canBack) {return}
    this.stack.pop()
    this.publish()
  }

  refresh(history?: number) {
    const view = this.current
    if (view.pending || view.stopped) {return}
    if (view.kind === 'session-capture') {
      if (!view.args.agent_id || !view.args.name || !view.args.expected_instance_id) {return}
      view.args = { ...view.args, mode: 'both', history_lines: history ?? view.args.history_lines ?? 0 }
    }
    if (view.kind === 'session-list' && !view.args.agent_id) {return}
    void this.load(view)
  }

  teardown() {
    this.alive = false
    this.stack = [{ kind: this.stack[0].kind, args: {}, pending: false }]
    this.publish()
  }
}
