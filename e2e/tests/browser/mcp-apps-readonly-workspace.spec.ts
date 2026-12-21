import { test, expect } from '@playwright/test'
import { execFileSync } from 'node:child_process'
import { createHash, randomUUID } from 'node:crypto'
import { copyFileSync, mkdtempSync, readFileSync, rmSync } from 'node:fs'
import os from 'node:os'
import path from 'node:path'

const web = path.resolve(__dirname, '../../../web')
const agent = {
  agent_id: 'agent-1', display_name: 'Cedar', hostname: 'cedar', status: 'online',
  session_count: 2, active_sessions: 1, last_heartbeat: '2026-12-18T00:00:00Z',
  addresses: [], protocols: null, metadata: { os_version: 'Linux', architecture: 'arm64', nession_version: '1.4.6' },
}
const sessions = {
  sessions: [
    { session_id: 'agent-1:build', name: 'build', instance_id: 'instance-1', window_count: 1, attached_clients: 1, project_id: null,
      metadata: { state: 'available', summary: { title: 'Build', tags: ['release'], revision: 1 } } },
    { session_id: 'agent-1:legacy', name: 'legacy', window_count: 1, attached_clients: 0, metadata: { state: 'unavailable' } },
  ],
  stale_agents: [],
}
const capture = {
  agent_id: 'agent-1', name: 'build', instance_id: 'instance-1', snapshot_id: 'snapshot-1',
  captured_at: '2026-12-18T00:00:00Z', rows: 24, cols: 80, mode: 'text',
  cursor: { known: false, row: 0, col: 0 }, history_lines_returned: 0, history_truncated: false,
  text: { screen: '<script>window.bad=true</script>\nready', history: '', history_omitted: false },
}
const png = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+aB9sAAAAASUVORK5CYII='

test.beforeAll(() => {
  test.setTimeout(120_000)
  execFileSync('npm', ['run', 'build:mcp'], { cwd: web, stdio: 'inherit' })
})

test('the source-bound packaged resource bytes match the wire descriptor', async ({}, testInfo) => {
  test.setTimeout(300_000)
  const repo = path.dirname(web)
  const sha = execFileSync('git', ['rev-parse', 'HEAD'], { cwd: repo, encoding: 'utf8' }).trim()
  const log = execFileSync('cargo', [
    'test', '-p', 'nession-mcp', '--test', 'integration',
    'mcp_apps_packaged',
  ], {
    cwd: repo,
    encoding: 'utf8',
    env: { ...process.env, NESSION_MCP_APPS_DIR: path.join(web, 'dist-mcp'), NESSION_MCP_APPS_SOURCE_SHA: sha },
    timeout: 280_000,
  })
  expect(log).toContain('2 passed')
  await testInfo.attach('packaged-resource-wire-receipt', { body: `source_sha=${sha}\n${log}`, contentType: 'text/plain' })
})

test('Linux standalone OCI image contains the exact verified MCP app binary', async ({}, testInfo) => {
  test.setTimeout(600_000)
  const repo = path.dirname(web)
  const sha = execFileSync('git', ['rev-parse', 'HEAD'], { cwd: repo, encoding: 'utf8' }).trim()
  const environment = { ...process.env, NESSION_MCP_APPS_DIR: path.join(web, 'dist-mcp'), NESSION_MCP_APPS_SOURCE_SHA: sha }
  execFileSync('cargo', ['build', '-p', 'nession-mcp'], { cwd: repo, env: environment, timeout: 360_000, stdio: 'inherit' })
  const metadata = JSON.parse(execFileSync('cargo', ['metadata', '--no-deps', '--format-version', '1'], { cwd: repo, encoding: 'utf8' }))
  const binary = path.join(metadata.target_directory, 'debug', 'nession-mcp')
  const expected = createHash('sha256').update(readFileSync(binary)).digest('hex')
  const context = mkdtempSync(path.join(os.tmpdir(), 'nession-mcp-apps-image-'))
  const tag = 'nession-mcp-apps-proof:' + randomUUID()
  let built = false
  try {
    copyFileSync(binary, path.join(context, 'nession-mcp'))
    execFileSync('docker', ['buildx', 'build', '--load', '--build-arg', `NESSION_SOURCE_REVISION=${sha}`,
      '--build-context', `mcp-bin=${context}`, '--file', 'Dockerfile.mcp.prebuilt', '--tag', tag, '.'],
    { cwd: repo, timeout: 180_000, stdio: 'inherit' })
    built = true
    const label = execFileSync('docker', ['image', 'inspect', '--format', '{{ index .Config.Labels "org.opencontainers.image.revision" }}', tag], { encoding: 'utf8' }).trim()
    const digest = execFileSync('docker', ['run', '--rm', '--network', 'none', '--entrypoint', 'sha256sum', tag, '/usr/local/bin/nession-mcp'], { encoding: 'utf8', timeout: 30_000 }).trim().split(/\s+/)[0]
    expect(label).toBe(sha)
    expect(digest).toBe(expected)
    await testInfo.attach('oci-package-receipt', { body: `source_sha=${sha}\nbinary_sha256=${digest}\n`, contentType: 'text/plain' })
  } finally {
    if (built) {
      execFileSync('docker', ['image', 'rm', tag], { stdio: 'inherit', timeout: 30_000 })
    }
    rmSync(context, { recursive: true, force: true })
  }
})

test('independent MCP Apps negotiate the standard host lifecycle and retain scoped observations', async ({ page }) => {
  const errors: string[] = []
  const external: string[] = []
  page.on('pageerror', error => errors.push(error.message))
  page.on('request', request => {
    if (!request.url().startsWith('https://mcp-host.test/') && !request.url().startsWith('https://mcp-view.test/')) external.push(request.url())
  })
  await page.route('https://mcp-host.test/', route => route.fulfill({ contentType: 'text/html', body: '<iframe title="Nession view" sandbox="allow-scripts" style="width:100%;height:800px;border:0"></iframe>' }))
  await page.route('https://mcp-view.test/**', route => {
    const filename = new URL(route.request().url()).pathname.slice(1)
    return route.fulfill({
      contentType: 'text/html',
      headers: { 'Content-Security-Policy': "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data:" },
      body: readFileSync(path.join(web, 'dist-mcp', filename)),
    })
  })
  await page.goto('https://mcp-host.test/')
  await page.evaluate(({ agent, sessions, capture, png }) => {
    const frame = document.querySelector('iframe')!
    let delayed: (() => void) | undefined
    const state = { entry: 'agent-list', error: '', delay: false, variant: 'default', calls: [] as { name: string; arguments: Record<string, unknown> }[] }
    const args = { agent_id: 'agent-1', name: 'build', expected_instance_id: 'instance-1' }
    const response = (name: string, image = false) => {
      if (state.error) return { isError: true, content: [{ type: 'text', text: state.error }] }
      const scope = { outcome: 'ok', agent_id: agent.agent_id }
      const handle = { chrome_id: 'fixture', instance_id: 'generation', tab_id: 'shared' }
      if (name === 'nession_chrome_list') return { content: [], structuredContent: { ...scope, instances: [
        { ...scope, ...handle, display_name: 'Fixture browser', connection: 'connected' },
      ] } }
      if (name === 'nession_chrome_tabs') return { content: [], structuredContent: { ...scope, ...handle,
        tabs: state.variant === 'revoked' ? [] : [{ handle, access: 'read_only', title: 'Shared fixture', document_epoch: 1 }] } }
      if (name === 'nession_chrome_screenshot') return { structuredContent: { ...scope, handle,
        document_epoch: 1, mime_type: 'image/png', width_px: 1, height_px: 1, byte_length: atob(png).length },
        content: [{ type: 'image', mimeType: 'image/png', data: png }] }
      if (name.endsWith('list_agents')) return { content: [], structuredContent: { agents: state.variant === 'empty' ? [] : [agent] } }
      if (name.endsWith('list_sessions')) return { content: [], structuredContent: state.variant === 'empty' ? { sessions: [], stale_agents: [] }
          : state.variant === 'unreachable' ? { sessions: [], stale_agents: ['agent-1'] } : sessions }
      if (state.variant === 'image') return {
        structuredContent: { ...capture, text: undefined, mode: 'image', image: { mime_type: 'image/png', width_px: 1, height_px: 1, byte_length: 68 } },
        content: [{ type: 'image', mimeType: 'image/png', data: png }],
      }
      return { structuredContent: image ? { ...capture, mode: 'both', image: { mime_type: 'image/png', width_px: 1, height_px: 1, byte_length: 68 } } : capture,
        content: image ? [{ type: 'image', mimeType: 'image/png', data: png }] : [] }
    }
    const notify = (method: string, params: object) => frame.contentWindow!.postMessage({ jsonrpc: '2.0', method, params }, '*')
    window.addEventListener('message', event => {
      if (event.source !== frame.contentWindow) return
      const request = event.data
      const reply = (result: object) => frame.contentWindow!.postMessage({ jsonrpc: '2.0', id: request.id, result }, '*')
      if (request.method === 'ui/initialize') reply({
        protocolVersion: request.params.protocolVersion, hostInfo: { name: 'Test host', version: '1.0.0' },
        hostCapabilities: { serverTools: {} }, hostContext: { theme: 'light', displayMode: 'inline', availableDisplayModes: ['inline', 'fullscreen'] },
      })
      if (request.method === 'ui/notifications/initialized') {
        const name = state.entry === 'chrome-list' ? 'nession_chrome_list' : state.entry === 'agent-list' ? 'nession_server_list_agents' : state.entry === 'session-list' ? 'nession_agent_list_sessions' : 'nession_agent_session_capture'
        notify('ui/notifications/tool-input', { arguments: state.entry === 'agent-list' ? {} : state.entry === 'session-list' || state.entry === 'chrome-list' ? { agent_id: args.agent_id } : args })
        notify('ui/notifications/tool-result', response(name))
      }
      if (request.method === 'tools/call') {
        state.calls.push({ name: request.params.name, arguments: request.params.arguments })
        if (state.delay) { delayed = () => reply(response(request.params.name, true)) } else { reply(response(request.params.name, true)) }
      }
      if (request.method === 'ui/request-display-mode') {
        reply({ mode: request.params.mode })
        notify('ui/notifications/host-context-changed', { displayMode: request.params.mode })
      }
    })
    Object.assign(window, { mcpTest: {
      load: (entry: string) => { state.entry = entry; state.error = ''; frame.src = `https://mcp-view.test/${entry}.html` },
      error: (message: string) => { state.error = message },
      variant: (variant: string) => { state.variant = variant },
      calls: () => state.calls,
      delay: () => { state.delay = true },
      release: () => { state.delay = false; delayed?.(); delayed = undefined },
      replace: () => {
        notify('ui/notifications/tool-input', { arguments: { ...args, expected_instance_id: 'instance-2' } })
        notify('ui/notifications/tool-result', { content: [], structuredContent: {
          ...capture, instance_id: 'instance-2', snapshot_id: 'snapshot-2', text: { ...capture.text, screen: 'new instance' },
        } })
      },
      teardown: () => frame.contentWindow!.postMessage({ jsonrpc: '2.0', id: 99, method: 'ui/resource-teardown', params: {} }, '*'),
    } })
  }, { agent, sessions, capture, png })
  const host = page.frameLocator('iframe')
  const load = (entry: string) => page.evaluate(entry => {
    ;(window as unknown as { mcpTest: { load: (entry: string) => void } }).mcpTest.load(entry)
  }, entry)
  const setError = (message: string) => page.evaluate(message => {
    ;(window as unknown as { mcpTest: { error: (message: string) => void } }).mcpTest.error(message)
  }, message)

  await load('agent-list')
  await expect(host.getByText('Cedar')).toBeVisible()
  await host.getByRole('button', { name: 'Expand' }).click()
  await expect(host.getByRole('button', { name: 'Compact' })).toBeVisible()
  await host.getByRole('button', { name: 'Compact' }).click()
  await expect(host.getByRole('button', { name: 'Expand' })).toBeVisible()
  await host.getByRole('button', { name: 'Sessions' }).click()
  await expect(host.getByText('Build', { exact: true })).toBeVisible()
  await expect(host.getByRole('button', { name: 'Open capture' }).nth(1)).toBeDisabled()
  await host.getByRole('searchbox').fill('release')
  await expect(host.getByText('legacy', { exact: true })).toHaveCount(0)
  await host.getByRole('button', { name: 'Open capture' }).click()
  await expect(host.getByRole('img', { name: 'Terminal snapshot' })).toBeVisible()
  await host.getByRole('img', { name: 'Terminal snapshot' }).evaluate((image: HTMLImageElement) => image.decode())
  await host.getByRole('button', { name: 'Text' }).click()
  await expect(host.locator('pre').first()).toContainText('<script>')
  await setError('Refresh timed out')
  await host.getByRole('button', { name: 'Refresh' }).click()
  await expect(host.getByRole('alert')).toContainText('Showing stale data')
  await expect(host.locator('pre').first()).toContainText('ready')
  await setError('conflict: Session instance replaced')
  await host.getByRole('button', { name: 'Refresh' }).click()
  await expect(host.getByRole('button', { name: 'Refresh' })).toBeDisabled()
  await host.getByRole('button', { name: 'Back' }).click()
  await host.getByRole('button', { name: 'Back' }).click()
  await expect(host.getByText('Cedar')).toBeVisible()

  await page.setViewportSize({ width: 390, height: 850 })
  await load('session-list')
  await expect(host.getByText('Build', { exact: true })).toBeVisible()
  await load('session-capture')
  await expect(host.locator('pre').first()).toContainText('ready')
  await expect(host.getByRole('button', { name: 'Screen' })).toBeDisabled()
  expect(await page.evaluate(() => (window as unknown as { mcpTest: { calls: () => unknown[] } }).mcpTest.calls())).toEqual([
    { name: 'nession_agent_list_sessions', arguments: { agent_id: 'agent-1' } },
    { name: 'nession_agent_session_capture', arguments: { agent_id: 'agent-1', name: 'build', expected_instance_id: 'instance-1', mode: 'both' } },
    ...Array.from({ length: 2 }, () => ({ name: 'nession_agent_session_capture', arguments: { agent_id: 'agent-1', name: 'build', expected_instance_id: 'instance-1', mode: 'both', history_lines: 0 } })),
  ])
  const variant = (value: string) => page.evaluate(value => {
    ;(window as unknown as { mcpTest: { variant: (value: string) => void } }).mcpTest.variant(value)
  }, value)
  await variant('empty')
  await load('agent-list')
  await expect(host.getByText('No registered Agents.')).toBeVisible()
  await load('session-list')
  await expect(host.getByText('No Sessions on this Agent.')).toBeVisible()
  await variant('unreachable')
  await load('session-list')
  await expect(host.getByRole('alert')).toContainText('Agent unavailable')
  await expect(host.getByText('Live inventory unavailable.')).toBeVisible()
  await variant('image')
  await load('session-capture')
  await expect(host.getByRole('button', { name: 'Text' })).toBeDisabled()
  await expect(host.getByRole('img', { name: 'Terminal snapshot' })).toBeVisible()
  await host.getByRole('img', { name: 'Terminal snapshot' }).evaluate((image: HTMLImageElement) => image.decode())
  await variant('default')
  await load('session-capture')
  await expect(host.locator('pre').first()).toContainText('ready')

  const command = (action: string) => page.evaluate(action => {
    ;(window as unknown as { mcpTest: Record<string, () => void> }).mcpTest[action]()
  }, action)
  await command('delay')
  await host.getByRole('button', { name: 'Refresh' }).click()
  await expect(host.getByRole('status')).toContainText('Refreshing')
  await command('replace')
  await expect(host.locator('pre').first()).toContainText('new instance')
  await command('release')
  await expect(host.locator('pre').first()).toContainText('new instance')
  await command('teardown')
  await expect(host.locator('main')).toHaveCount(0)
  await load('chrome-list')
  await host.getByRole('button', { name: 'Open tabs' }).click()
  await expect(host.getByText('Shared fixture · Read only')).toBeVisible()
  await host.getByRole('button', { name: 'View tab' }).click()
  const frame = host.getByRole('img', { name: 'Captured browser viewport' })
  await expect(frame).toBeVisible()
  await frame.evaluate((image: HTMLImageElement) => image.decode())
  await host.getByRole('button', { name: 'Refresh' }).click()
  await expect(frame).toBeVisible()
  await variant('revoked')
  await expect(frame).toHaveCount(0)
  await expect(host.getByRole('alert')).toContainText('Tab access or document changed')
  expect(errors).toEqual([])
  expect(external).toEqual([])
})
