// End-to-end check of an installed openGym Server: sign up with a software passkey, save a workout,
// read it back — through web.mjs, the way the browser does.
// Usage: node test/e2e.mjs <origin, e.g. http://localhost:8180> <openGym tag, e.g. v1.4.5>
// The software passkey is openGym's own test helper, imported from a fresh download of <tag> into a
// temp folder that is deleted on exit — never copied into this repo.
import { execFileSync } from 'node:child_process'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { pathToFileURL } from 'node:url'

const [origin, tag] = process.argv.slice(2)
if (!origin || !tag) { console.error('usage: e2e.mjs <origin> <tag>'); process.exit(2) }

const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'opengym-e2e-'))
const cleanup = () => fs.rmSync(tmp, { recursive: true, force: true })
process.on('exit', cleanup)
for (const sig of ['SIGINT', 'SIGTERM']) process.on(sig, () => process.exit(1))

function fail(msg) { console.error('✕ ' + msg); process.exit(1) }
function pass(msg) { console.log('✓ ' + msg) }

execFileSync('git', ['-c', 'advice.detachedHead=false', 'clone', '--quiet', '--depth', '1', '--branch', tag, '--filter=blob:none', '--sparse',
  'https://github.com/DuarteSantos8/openGym', tmp + '/src'])
execFileSync('git', ['-C', tmp + '/src', 'sparse-checkout', 'set', 'api/test'])
const { softPasskey } = await import(pathToFileURL(tmp + '/src/api/test/helpers.mjs').href)

let cookie = ''
async function call(method, p, body) {
  const r = await fetch(origin + p, {
    method, redirect: 'manual',
    headers: { 'content-type': 'application/json', origin, ...(cookie ? { cookie } : {}) },
    body: body ? JSON.stringify(body) : undefined,
  })
  const set = r.headers.getSetCookie?.() ?? []
  if (set.length) cookie = set.map(c => c.split(';')[0]).join('; ')
  const text = await r.text()
  let json = null
  try { json = JSON.parse(text) } catch {}
  return { status: r.status, json, text }
}

const health = await call('GET', '/api/health')
if (health.status !== 200) fail(`/api/health answered ${health.status}`)
pass('server answers through the web front')

const key = softPasskey(origin)
const opt = await call('POST', '/api/register/options', { name: 'Release Test' })
if (opt.status !== 200) fail(`register/options ${opt.status}: ${opt.text}`)
const made = await call('POST', '/api/register/verify', { cid: opt.json.cid, credential: key.attestation(opt.json.options.challenge) })
if (made.status !== 200 || !cookie) fail(`register/verify ${made.status}: ${made.text}`)
pass(`account created: ${made.json.user.name}`)

const before = await call('GET', '/api/data')
if (before.status !== 200) fail(`GET /api/data ${before.status}: ${before.text}`)
const day = new Date().toISOString().slice(0, 10)
const workout = {
  id: 'release-test-1', d: day, name: 'Release test', start: Date.now() - 1800000, end: Date.now(), vol: 600, prs: [],
  entries: [{ id: '0001', target: { sets: 1, reps: 10, weight: 20 }, sets: [{ w: 20, r: 10, done: true }] }],
}
const state = { ...(before.json.state || {}), unit: 'kg', lang: 'en', routines: [], workouts: [workout] }
const saved = await call('PUT', '/api/data', { state, rev: before.json.rev })
if (saved.status !== 200) fail(`PUT /api/data ${saved.status}: ${saved.text}`)
pass('workout saved')

const after = await call('GET', '/api/data')
const back = after.json?.state?.workouts?.find(w => w.id === workout.id)
if (!back || back.entries[0].sets[0].w !== 20) fail('the saved workout did not come back')
pass(`workout read back (rev ${after.json.rev})`)
