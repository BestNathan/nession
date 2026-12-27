import { build } from 'vite'
import { readFile, writeFile, mkdir, readdir, rm } from 'node:fs/promises'
import { createHash } from 'node:crypto'
import { execFileSync } from 'node:child_process'

const targets = ['session-capture', 'session-list', 'agent-list', 'chrome-list', 'chrome-tabs', 'chrome-view', 'chrome-auth']
const selected = process.argv.slice(2)
if (selected.length > 1 || selected.some(target => !targets.includes(target))) {
  throw new Error(`Usage: pnpm run build:mcp [${targets.join("|")}]`)
}
const sourceSha = execFileSync('git', ['rev-parse', 'HEAD'], { encoding: 'utf8' }).trim()
await mkdir('dist-mcp', { recursive: true })
await rm('dist-mcp/manifest.json', { force: true })
const entries = []
for (const target of selected.length ? selected : targets) {
  process.env.NESSION_MCP_APP_TARGET = target
  await build({ configFile: 'vite.config.ts' })
  const dir = `dist-mcp/${target}`
  const files = await readdir(dir)
  if (files.length !== 1 || files[0] !== 'index.html') throw new Error(`Unresolved output for ${target}`)
  const bytes = await readFile(`${dir}/index.html`)
  const html = bytes.toString('utf8')
  if (bytes.length > 4 * 1024 * 1024 || /<(script|link)\b[^>]*\b(src|href)=/i.test(html)) {
    throw new Error(`Invalid standalone HTML for ${target}`)
  }
  await writeFile(`dist-mcp/${target}.html`, bytes)
  await rm(dir, { recursive: true })
  entries.push({ uri: `ui://nession/${target}.html`, file: `${target}.html`, sha256: createHash('sha256').update(bytes).digest('hex') })
}
if (!selected.length) await writeFile('dist-mcp/manifest.json', JSON.stringify({ source_sha: sourceSha, entries }, null, 2) + '\n')
