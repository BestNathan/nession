import { test, expect } from '@playwright/test'
import { execFileSync } from 'node:child_process'
import { createHash, randomUUID } from 'node:crypto'
import { copyFileSync, mkdtempSync, readFileSync, rmSync } from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { buildMcpApps, verifyMcpAppsWorkspace } from '../../helpers/mcp-apps-browser'

const web = path.resolve(__dirname, '../../../web')

test.beforeAll(() => {
  test.setTimeout(120_000)
  buildMcpApps()
})

test('the source-bound packaged resource bytes match the wire descriptor', async ({}, testInfo) => {
  test.setTimeout(300_000)
  const repo = path.dirname(web)
  const sha = execFileSync('git', ['rev-parse', 'HEAD'], { cwd: repo, encoding: 'utf8' }).trim()
  const env = { ...process.env, NESSION_MCP_APPS_DIR: path.join(web, 'dist-mcp'), NESSION_MCP_APPS_SOURCE_SHA: sha }
  const protocolLog = execFileSync('cargo', [
    'test', '-p', 'nession-mcp', '--test', 'integration',
    'mcp_apps_packaged',
  ], {
    cwd: repo,
    encoding: 'utf8',
    env,
    timeout: 280_000,
  })
  expect(protocolLog).toContain('mcp_apps_packaged_descriptors_and_resources_preserve_original_tools ... ok')
  expect(protocolLog).toContain('1 passed')
  const standaloneLog = execFileSync('cargo', [
    'test', '-p', 'nession-workspace-tests', '--test', 'integration',
    'mcp_apps_packaged',
  ], {
    cwd: repo,
    encoding: 'utf8',
    env,
    timeout: 280_000,
  })
  expect(standaloneLog).toContain('mcp_apps_packaged_standalone_binary_serves_manifest_bytes ... ok')
  expect(standaloneLog).toContain('1 passed')
  await testInfo.attach('packaged-resource-wire-receipt', { body: `source_sha=${sha}\n${protocolLog}\n${standaloneLog}`, contentType: 'text/plain' })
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
  await verifyMcpAppsWorkspace(page)
})
