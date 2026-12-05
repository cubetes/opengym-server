// openNutrition inside the packaged app, through its own API (CI's e2e job):
//   node test/nutrition-e2e.mjs log <base url> <state file> [note]   first account (or sign in), find a
//                                                                     food in the catalogue, log it
//   node test/nutrition-e2e.mjs has <base url> <state file> <note> [missing]   that entry is (not) there
// The state file keeps the session and the day between calls.
import { readFileSync, writeFileSync, existsSync } from 'node:fs'

const [mode, base, stateFile, note = 'first', missing] = process.argv.slice(2)
const fail = (m) => { console.error(`✕ ${m}`); process.exit(1) }
if (!['log', 'has'].includes(mode) || !base || !stateFile) fail('usage: log|has <base url> <state file> [note]')

const state = existsSync(stateFile) ? JSON.parse(readFileSync(stateFile, 'utf8')) : {}
const login = { email: 'e2e@example.invalid', password: 'a long e2e password' }

async function call(path, { method = 'GET', body } = {}) {
  const headers = { 'content-type': 'application/json' }
  if (state.cookie) headers.cookie = state.cookie
  const r = await fetch(base + path, { method, headers, body: body && JSON.stringify(body) })
  const cookies = r.headers.getSetCookie?.() ?? []
  const session = cookies.map((c) => c.split(';')[0]).find((c) => c.startsWith('on_session='))
  if (session) state.cookie = session
  const text = await r.text()
  let json
  try { json = JSON.parse(text) } catch { json = text }
  return { status: r.status, json }
}

// Up within two minutes (the first start applies its database changes).
const t0 = Date.now()
for (;;) {
  try { if ((await fetch(`${base}/api/v1/health`)).ok) break } catch {}
  if (Date.now() - t0 > 120_000) fail(`${base}/api/v1/health never answered`)
  await new Promise((r) => setTimeout(r, 1000))
}

if (!state.cookie) {
  const reg = await call('/api/v1/auth/register', { method: 'POST', body: { ...login, displayName: 'E2E' } })
  if (reg.status !== 201) {
    const li = await call('/api/v1/auth/login', { method: 'POST', body: login })
    if (li.status >= 300) fail(`neither sign-up (${reg.status} ${JSON.stringify(reg.json)}) nor sign-in (${li.status}) worked`)
  }
}

if (mode === 'log') {
  const found = await call('/api/v1/foods?q=banana')
  if (found.status !== 200) fail(`food search: ${found.status} ${JSON.stringify(found.json)}`)
  const ids = JSON.stringify(found.json).match(/"id":"([0-9a-f-]{36})"/)
  if (!ids) fail(`the catalogue has no banana: ${JSON.stringify(found.json).slice(0, 300)}`)
  state.day ??= new Date().toISOString().slice(0, 10)
  const e = await call('/api/v1/diary/entries', { method: 'POST', body: { date: state.day, mealSlot: 'breakfast', amount: 120, unit: 'g', foodId: ids[1], note } })
  if (e.status !== 201) fail(`logging the food: ${e.status} ${JSON.stringify(e.json)}`)
  writeFileSync(stateFile, JSON.stringify(state))
  console.log(`✓ logged 120 g of a catalogue banana on ${state.day} (${note})`)
} else {
  writeFileSync(stateFile, JSON.stringify(state))
  const d = await call(`/api/v1/diary/${state.day}`)
  if (d.status !== 200) fail(`reading the diary: ${d.status} ${JSON.stringify(d.json)}`)
  const there = JSON.stringify(d.json).includes(`"note":"${note}"`)
  if (missing ? there : !there) fail(`the entry "${note}" is ${missing ? 'still there' : 'gone'}: ${JSON.stringify(d.json).slice(0, 400)}`)
  console.log(`✓ the entry "${note}" is ${missing ? 'gone, as it should be' : 'there'}`)
}
