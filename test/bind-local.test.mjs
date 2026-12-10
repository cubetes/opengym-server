// Tests for server/bind-local.cjs: resolving the external Claude runtime via OPENGYM_COACH_RUNTIME.
// Run: node --test test/
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { fileURLToPath, pathToFileURL } from 'node:url'

const here = path.dirname(fileURLToPath(import.meta.url))
const bindLocal = path.join(here, '..', 'server', 'bind-local.cjs')

test('resolves @anthropic-ai/claude-agent-sdk from OPENGYM_COACH_RUNTIME when present', () => {
  const tmp = fs.mkdtempSync(path.join(fs.realpathSync(os.tmpdir()), 'bind-local-ok-'))
  try {
    const pkgDir = path.join(tmp, 'rt', 'node_modules', '@anthropic-ai', 'claude-agent-sdk')
    fs.mkdirSync(pkgDir, { recursive: true })
    fs.writeFileSync(path.join(pkgDir, 'package.json'), JSON.stringify({
      name: '@anthropic-ai/claude-agent-sdk',
      version: '0.3.302',
      type: 'module',
      exports: { '.': './sdk.mjs' },
    }))
    fs.writeFileSync(path.join(pkgDir, 'sdk.mjs'), 'export const marker = "from-external-runtime"')
    const app = path.join(tmp, 'app.mjs')
    fs.writeFileSync(app, `
      const mod = await import('@anthropic-ai/claude-agent-sdk')
      const resolved = import.meta.resolve('@anthropic-ai/claude-agent-sdk')
      console.log(JSON.stringify({ marker: mod.marker, resolved }))
    `)
    const out = execFileSync(process.execPath, ['--require', bindLocal, app], {
      env: { ...process.env, OPENGYM_COACH_RUNTIME: path.join(tmp, 'rt') },
      encoding: 'utf8',
    })
    const got = JSON.parse(out.trim())
    assert.equal(got.marker, 'from-external-runtime')
    assert.equal(got.resolved, pathToFileURL(path.join(pkgDir, 'sdk.mjs')).href)
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true })
  }
})

test('throws ERR_MODULE_NOT_FOUND when OPENGYM_COACH_RUNTIME is empty or missing', () => {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'bind-local-miss-'))
  try {
    const app = path.join(tmp, 'app.mjs')
    fs.writeFileSync(app, `
      try {
        await import('@anthropic-ai/claude-agent-sdk')
        console.log('UNEXPECTED_OK')
      } catch (e) {
        console.log(e.code)
      }
    `)
    const out = execFileSync(process.execPath, ['--require', bindLocal, app], {
      env: { ...process.env, OPENGYM_COACH_RUNTIME: path.join(tmp, 'missing') },
      encoding: 'utf8',
    })
    assert.equal(out.trim(), 'ERR_MODULE_NOT_FOUND')
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true })
  }
})
