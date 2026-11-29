// Release check: an installed openGym Server answers like upstream's nginx + API would. Runs on
// macOS, Windows and Linux.
// Usage: node test/server-check.mjs <web port> <api port> <resources folder> <data folder>
//   resources = the app's files (holds server/dist and server/csp.txt); data = OPENGYM_SERVER_HOME or
//   the app's data folder (holds exercise-media/, downloaded on first run).
import fs from 'node:fs'
import http from 'node:http'
import net from 'node:net'
import os from 'node:os'
import path from 'node:path'

const [web, api, resources, root] = process.argv.slice(2)
if (!web || !api || !resources || !root) { console.error('usage: server-check.mjs <web port> <api port> <resources> <data folder>'); process.exit(2) }
const B = `http://127.0.0.1:${web}`
const DIST = path.join(resources, 'server', 'dist')
const MEDIA = path.join(root, 'exercise-media')
let ok = 0, bad = 0

function check(name, got, want) {
  if (String(got) === String(want)) { console.log(`✓ ${name}: ${got}`); ok++ }
  else { console.log(`✕ ${name}: got '${got}', want '${want}'`); bad++ }
}
const get = (url, headers = {}) => fetch(url, { redirect: 'manual', headers }).catch(e => ({ status: `error ${e.cause?.code ?? e.message}`, headers: new Headers(), arrayBuffer: async () => new ArrayBuffer(0) }))
const code = async url => (await get(url)).status
const first = dir => { try { return fs.readdirSync(dir).filter(f => !f.startsWith('.')).sort()[0] } catch { return undefined } }

// A request with the path exactly as written: fetch would tidy "/.." away.
const raw = p => new Promise(resolve => {
  http.get({ host: '127.0.0.1', port: web, path: p }, r => { r.resume(); resolve(r.statusCode) }).on('error', e => resolve(`error ${e.code}`))
})
// Refused = nothing listens on that address. No other address to try counts as refused.
const refused = (host, port) => !host ? Promise.resolve(true) : new Promise(resolve => {
  const s = net.connect({ host, port, timeout: 2000 })
  s.on('connect', () => { s.destroy(); resolve(false) })
  s.on('timeout', () => { s.destroy(); resolve(true) })
  s.on('error', () => resolve(true))
})

check('health through the web page', await code(`${B}/api/health`), 200)
check('health on the API', await code(`http://127.0.0.1:${api}/api/health`), 200)
check('home page', await code(`${B}/`), 200)
const deep = await get(`${B}/workouts/abc?x=1`)
check('deep link redirects home', `${deep.status} ${deep.headers.get('location') && new URL(deep.headers.get('location'), B).href}`, `302 ${B}/?x=1`)
const mp4 = first(path.join(MEDIA, 'clip'))
check('exercise video', await code(`${B}/exercise-media/clip/${mp4}`), 200)
const part = await get(`${B}/exercise-media/clip/${mp4}`, { Range: 'bytes=0-99' })
check('video byte range (iPhone)', `${part.status} ${(await part.arrayBuffer()).byteLength}`, '206 100')
const img = await get(`${B}/exercise-media/still/${first(path.join(MEDIA, 'still'))}`)
check('exercise image', `${img.status} ${img.headers.get('content-type')}`, '200 image/webp')
check('media: no embedding by other sites', img.headers.get('cross-origin-resource-policy'), 'same-origin')
check('media: cached 30 days', img.headers.get('cache-control'), 'public, max-age=2592000, immutable')
const home = await get(`${B}/`)
check('X-Frame-Options', home.headers.get('x-frame-options'), 'DENY')
check('X-Content-Type-Options', home.headers.get('x-content-type-options'), 'nosniff')
check('Referrer-Policy', home.headers.get('referrer-policy'), 'same-origin')
let csp = 'csp.txt missing'
try { csp = fs.readFileSync(path.join(resources, 'server', 'csp.txt'), 'utf8').trim() } catch {}
check("CSP is upstream's", home.headers.get('content-security-policy'), csp)
const js = fs.readdirSync(path.join(DIST, 'assets')).find(f => f.endsWith('.js'))
check('hashed script cached for a year', (await get(`${B}/assets/${js}`)).headers.get('cache-control'), 'public, max-age=31536000, immutable')
// web.mjs resolves "/.." inside the page folder, finds nothing and sends you home: never the file.
check('path outside the web page not served', String(await raw('/../server/api/package.json')).replace(/^200$/, 'SERVED'), 302)
const lan = Object.values(os.networkInterfaces()).flat().find(a => a.family === 'IPv4' && !a.internal)?.address
const outside = (await refused(lan, web)) && (await refused(lan, api))
check(`listens on 127.0.0.1 only${lan ? '' : ' (no other address to try)'}`, outside ? 'yes' : `answers on ${lan}`, 'yes')
console.log(`${ok} passed, ${bad} failed`)
process.exit(bad ? 1 : 0)
