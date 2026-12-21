import { test } from '@playwright/test'
import { buildMcpApps, verifyMcpAppsWorkspace } from '../../../../helpers/mcp-apps-browser'

test.beforeAll(() => {
  test.setTimeout(120_000)
  buildMcpApps()
})

test('SC-01: public MCP Apps refresh with scoped tool arguments', async ({ page }, testInfo) => {
  await verifyMcpAppsWorkspace(page)
  testInfo.annotations.push({
    type: 'evidence',
    description: 'Agent List, Session List, and Capture refreshed with exact business arguments in the standard Host, with and without outer account metadata. An expired Capture retained its last snapshot and stopped refreshing.',
  })
})
