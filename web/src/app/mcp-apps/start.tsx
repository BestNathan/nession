import { createRoot } from 'react-dom/client'
import { connectMcpApp } from '@/platform/mcp-apps/bridge'
import { WorkspaceController } from './controller'
import { Workspace } from './Workspace'
import type { Entry } from './types'
import './styles.css'

export function start(entry: Entry) {
  const element = document.getElementById('root')
  if (!element) {throw new Error('Missing MCP app root')}
  const root = createRoot(element)
  const controller = new WorkspaceController(entry, (name, args) => app.callServerTool({ name, arguments: args }), render)
  const app = connectMcpApp({
    input: args => controller.input(args),
    result: result => controller.result(result),
    error: message => controller.error(message),
    teardown: () => controller.teardown(),
    context: render,
  })
  function render() {
    if (!controller.active) {
      root.unmount()
      return
    }
    const context = app.getHostContext()
    const expanded = context?.displayMode === 'fullscreen'
    const canExpand = context?.availableDisplayModes?.includes('fullscreen') && context.availableDisplayModes.includes('inline')
    root.render(<Workspace view={controller.current} actions={controller} canBack={controller.canBack}
      display={canExpand ? { expanded, toggle: () => { void app.requestDisplayMode({ mode: expanded ? 'inline' : 'fullscreen' }).catch(() => controller.error('Display mode unavailable.')) } } : undefined} />)
  }
  render()
}
