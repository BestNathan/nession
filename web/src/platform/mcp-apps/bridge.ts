import { App } from '@modelcontextprotocol/ext-apps'

export type ToolResult = Awaited<ReturnType<App['callServerTool']>>
export type ToolArguments = Record<string, unknown>

export function connectMcpApp(
  handlers: {
    input: (args: ToolArguments) => void
    result: (result: ToolResult) => void
    error: (message: string) => void
    teardown: () => void
    context: () => void
  },
) {
  const app = new App({ name: 'Nession', version: '1.0.0' }, {})
  const applyContext = () => {
    const context = app.getHostContext()
    document.documentElement.classList.toggle('dark', context?.theme === 'dark')
    handlers.context()
  }
  app.ontoolinput = ({ arguments: args }) => handlers.input(args ?? {})
  app.ontoolresult = handlers.result
  app.ontoolcancelled = () => handlers.error('Tool call cancelled.')
  app.onhostcontextchanged = applyContext
  app.onteardown = async () => {
    handlers.teardown()
    return {}
  }
  void app.connect().then(applyContext, () => handlers.error('Could not connect to the MCP host.'))
  return app
}
