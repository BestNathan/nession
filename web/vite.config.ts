/// <reference types="vitest/config" />
import { defineConfig, loadEnv } from 'vite'
import react from '@vitejs/plugin-react'
import tailwindcss from '@tailwindcss/vite'
import path from 'path'
import fs from 'fs'
import { viteSingleFile } from 'vite-plugin-singlefile'
import {
  TERMINAL_COLS_ENV,
  TERMINAL_WEB_FONT_SIZE_ENV,
  parseTerminalBuildConfig,
} from './src/platform/terminal-runtime/terminalConfig'

const DEFAULT_COVERAGE_INCLUDE = ['src/**/*.{ts,tsx}']

function resolveCoverageInclude(): string[] {
  const includeFile = process.env.NESSION_WEB_COVERAGE_INCLUDE_FILE
  if (!includeFile) { return DEFAULT_COVERAGE_INCLUDE }
  const raw = fs.readFileSync(includeFile, 'utf8')
  const parsed: unknown = JSON.parse(raw)
  if (!Array.isArray(parsed) || parsed.length === 0) {
    throw new Error('NESSION_WEB_COVERAGE_INCLUDE_FILE must be a non-empty JSON array of src/ paths')
  }
  const seen = new Set<string>()
  const result: string[] = []
  for (const item of parsed) {
    if (
      typeof item !== 'string' ||
      !item.startsWith('src/') ||
      item.includes('\0') ||
      item.split('/').some((seg) => seg === '' || seg === '.' || seg === '..')
    ) {
      throw new Error(`Invalid coverage.include entry: ${String(item)}`)
    }
    if (!seen.has(item)) {
      seen.add(item)
      result.push(item)
    }
  }
  return result
}

/** Override in web/.env.development.local, e.g. http://staging.nession.nhome.local */
function devWsProxyTarget(mode: string): string {
  const env = loadEnv(mode, __dirname, '')
  return env.NESSION_DEV_WS_PROXY ?? 'http://localhost:19090'
}

function mcpConfig(mcpTarget: string) {
    if (!['agent-list', 'session-list', 'session-capture', 'chrome-list', 'chrome-tabs', 'chrome-view', 'chrome-auth'].includes(mcpTarget)) {
      throw new Error('Unknown MCP app target')
    }
    return {
      root: path.resolve(__dirname, 'src/app/mcp-apps', mcpTarget),
      resolve: {
        alias: {
          '@': path.resolve(__dirname, 'src'),
          '@nession/file-linkify': path.resolve(__dirname, './packages/file-linkify/src/index.ts'),
        },
      },
      plugins: [tailwindcss(), react(), viteSingleFile()],
      build: { outDir: path.resolve(__dirname, 'dist-mcp', mcpTarget), emptyOutDir: true },
    }
}

export default defineConfig(({ mode }) => {
  if (process.env.NESSION_MCP_APP_TARGET) {
    return mcpConfig(process.env.NESSION_MCP_APP_TARGET)
  }
  const devWsProxy = devWsProxyTarget(mode)

  // #2487 SC-07: validate the optional fixed-cols / Web-max-font build inputs
  // before producing a bundle. The same parser runs in the app, so the build
  // and the artifact cannot disagree about what an input means. Values come
  // from .env files and the process environment, with the explicit process
  // value winning (CI passes them there).
  const env = { ...loadEnv(mode, __dirname, 'VITE_'), ...process.env }
  const terminal = parseTerminalBuildConfig({
    [TERMINAL_COLS_ENV]: env[TERMINAL_COLS_ENV],
    [TERMINAL_WEB_FONT_SIZE_ENV]: env[TERMINAL_WEB_FONT_SIZE_ENV],
  })
  if (terminal.errors.length > 0) {
    throw new Error(
      'Invalid terminal build configuration:\n  ' + terminal.errors.join('\n  '),
    )
  }
  console.log('WEB_TERMINAL_CONFIG_V1 ' + JSON.stringify({
    schema_version: 1,
    cols: terminal.config.cols,
    web_max_font_size: terminal.config.webMaxFontSize,
    cols_source: terminal.sources.cols,
    web_font_source: terminal.sources.webMaxFontSize,
  }))

  return {
  plugins: [tailwindcss(), react()],
  resolve: {
    alias: {
      '@': path.resolve(__dirname, './src'),
      '@nession/file-linkify': path.resolve(__dirname, './packages/file-linkify/src/index.ts'),
    },
  },
  server: {
    port: 13000,
    proxy: {
      '/ws': {
        target: devWsProxy,
        ws: true,
        changeOrigin: true,
      },
      '/api': {
        target: devWsProxy,
        changeOrigin: true,
      },
    },
  },
  build: {
    outDir: 'dist',
    sourcemap: true,
  },
  preview: {
    port: 4173,
    proxy: {
      '/ws': {
        target: devWsProxy,
        ws: true,
        changeOrigin: true,
      },
      '/api': {
        target: devWsProxy,
        changeOrigin: true,
      },
    },
  },
  test: {
    globals: true,
    // Suppress jsdom warnings that aren't actionable (canvas, focus-lock internals).
    // Applies to all projects; integration is the only one that currently emits them.
    onConsoleLog(log: string): boolean | void {
      if (log.includes("HTMLCanvasElement's getContext")) { return false; }
      if (log.includes('Function components cannot be given refs')) { return false; }
    },
    projects: [
      {
        extends: true,
        test: {
          name: 'unit',
          include: [
            'src/**/__tests__/unit/**/*.test.{ts,tsx}',
            'packages/**/__tests__/**/*.test.ts',
          ],
          environment: 'node',
          css: false,
        },
      },
      {
        extends: true,
        test: {
          name: 'integration',
          include: ['src/**/__tests__/integration/**/*.test.{ts,tsx}'],
          environment: 'jsdom',
          setupFiles: './src/test/setup.ts',
          css: false,
        },
      },
    ],
    coverage: {
      provider: 'v8',
      reporter: process.env.CI === 'true'
        ? ['text', 'json-summary']
        : ['text', 'html', 'json-summary'],
      thresholds: {
        lines: 80,
        functions: 72,
        branches: 65,
        statements: 78,
      },
      include: resolveCoverageInclude(),
      exclude: [
        'src/main.tsx',
        'src/vite-env.d.ts',
        'src/components/ui/**',
        'src/test/**',
        'src/App.tsx',
        // Deep link restoration - requires react-router integration testing
        'src/app/useDeepLinkRestore.ts',
        // ── WebSocket / interval integration (browser-only, covered by E2E) ──
        'src/app/useVisibilityReconnect.ts',
        'src/capabilities/env/components/EnvUploadDialog.tsx',
        'src/capabilities/env/components/EnvInlineEditor.tsx',
        'src/capabilities/env/hooks/useEnvManager.ts',
      ],
    },
  },
  }
})
