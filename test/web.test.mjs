// Tests for server/web.mjs: static files + /api proxy, mirroring upstream's nginx config.
// Run: node --test test/
import { test, before, after } from 'node:test'
import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import fs from 'node:fs'
import http from 'node:http'
import net from 'node:net'
import os from 'node:os'
import path from 'node:path'
import { fileURLToPath } from 'node:url'

const here = path.dirname(fileURLToPath(import.meta.url))
const webMjs = path.join(here, '..', 'server', 'web.mjs')
const CSP = "default-src 'self'; object-src 'none'"

const freePort = () => new Promise(res => {
  const s = net.createServer().listen(0, '127.0.0.1', () => { const p = s.address().port; s.close(() => res(p)) })
})

let tmp, dist, media, webPort, apiPort, api, web

function get(p, headers = {}, method = 'GET', body) {
  return new Promise((res, rej) => {
    const req = http.request({ host: '127.0.0.1', port: webPort, path: p, method, headers }, r => {
      const chunks = []
      r.on('data', c => chunks.push(c))
      r.on('end', () => res({ status: r.statusCode, headers: r.headers, body: Buffer.concat(chunks) }))
    })
    req.on('error', rej)
    req.end(body)
  })
}

before(async () => {
  tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'web-test-'))
  dist = path.join(tmp, 'dist')
  fs.mkdirSync(path.join(dist, 'assets'), { recursive: true })
  media = path.join(tmp, 'media')  // outside DIST, like the real install
  fs.mkdirSync(path.join(media, 'still'), { recursive: true })
  fs.writeFileSync(path.join(media, 'still', 's.webp'), 'still-from-media-dir')
  fs.writeFileSync(path.join(dist, 'index.html'), '<!doctype html><title>openGym</title>')
  fs.writeFileSync(path.join(dist, 'assets', 'app-AbC123.js'), 'console.log(1)')
  fs.writeFileSync(path.join(dist, 'sw.js'), 'self')
  fs.writeFileSync(path.join(dist, 'icon-512.png'), 'png')
  fs.writeFileSync(path.join(media, 'x.mp4'), Buffer.alloc(1000, 7))
  fs.writeFileSync(path.join(tmp, 'package.json'), '{"secret":true}')  // outside DIST: must never be served
  // web.mjs reads csp.txt beside itself; the test copies web.mjs next to a fixture csp.txt
  fs.copyFileSync(webMjs, path.join(tmp, 'web.mjs'))
  fs.writeFileSync(path.join(tmp, 'csp.txt'), CSP + '\n')
  ;[webPort, apiPort] = [await freePort(), await freePort()]
  api = http.createServer((req, res) => {
    const chunks = []
    req.on('data', c => chunks.push(c))
    req.on('end', () => {
      res.setHeader('content-type', 'application/json')
      res.end(JSON.stringify({ method: req.method, url: req.url, body: Buffer.concat(chunks).toString(),
        xff: req.headers['x-forwarded-for'], realIp: req.headers['x-real-ip'], cf: req.headers['cf-connecting-ip'],
        proto: req.headers['x-forwarded-proto'], host: req.headers.host }))
    })
  }).listen(apiPort, '127.0.0.1')
})

after(() => { web?.kill(); api?.close(); fs.rmSync(tmp, { recursive: true, force: true }) })

// Every test after the first relies on the server started here.
test('serves index with security headers', async () => {
  // run the copy beside the fixture csp.txt
  web = spawn(process.execPath, [path.join(tmp, 'web.mjs')], {
    env: { ...process.env, WEB_PORT: String(webPort), PORT: String(apiPort), DIST: dist, MEDIA: media }, stdio: 'inherit' })
  for (let i = 0; i < 50 && !(await get('/').then(() => true, () => false)); i++) await new Promise(r => setTimeout(r, 100))
  const r = await get('/')
  assert.equal(r.status, 200)
  assert.match(r.body.toString(), /<title>openGym/)
  assert.match(r.headers['content-type'], /text\/html/)
  assert.equal(r.headers['x-frame-options'], 'DENY')
  assert.equal(r.headers['x-content-type-options'], 'nosniff')
  assert.equal(r.headers['referrer-policy'], 'same-origin')
})

test('csp header equals csp.txt', async () => {
  assert.equal((await get('/')).headers['content-security-policy'], CSP)
})

test('hashed asset is immutable, other js is no-cache', async () => {
  const a = await get('/assets/app-AbC123.js')
  assert.equal(a.status, 200)
  assert.match(a.headers['content-type'], /javascript/)
  assert.equal(a.headers['cache-control'], 'public, max-age=31536000, immutable')
  assert.equal((await get('/sw.js')).headers['cache-control'], 'no-cache, must-revalidate')
})

// nginx: /exercise-media/ always gets CORP same-origin (licence guard); media files cache 30 days.
// The media live outside the app (downloaded from openGym on first run), in MEDIA.
test('exercise media come from the MEDIA folder', async () => {
  const r = await get('/exercise-media/still/s.webp')
  assert.equal(r.status, 200)
  assert.equal(r.body.toString(), 'still-from-media-dir')
  assert.equal(r.headers['content-type'], 'image/webp')
})

test('traversal out of the MEDIA folder is refused', async () => {
  const r = await get('/exercise-media/%2e%2e/%2e%2e/package.json')
  assert.notEqual(r.status, 200)
  assert.ok(!r.body.toString().includes('secret'))
})

test('exercise media has CORP and a 30-day cache', async () => {
  const r = await get('/exercise-media/x.mp4')
  assert.equal(r.headers['cross-origin-resource-policy'], 'same-origin')
  assert.equal(r.headers['cache-control'], 'public, max-age=2592000, immutable')
})

test('images elsewhere cache 30 days without CORP', async () => {
  const r = await get('/icon-512.png')
  assert.equal(r.status, 200)
  assert.equal(r.headers['cache-control'], 'public, max-age=2592000, immutable')
  assert.equal(r.headers['cross-origin-resource-policy'], undefined)
})

test('missing path redirects to / keeping query', async () => {
  const r = await get('/workouts/123?tab=sets')
  assert.equal(r.status, 302)
  assert.equal(r.headers.location, '/?tab=sets')
})

test('api request is proxied with body and query', async () => {
  const r = await get('/api/sync?since=5', { 'content-type': 'application/json', host: 'mac.example:8443' }, 'POST', '{"a":1}')
  assert.equal(r.status, 200)
  const echo = JSON.parse(r.body)
  assert.equal(echo.method, 'POST')
  assert.equal(echo.url, '/api/sync?since=5')
  assert.equal(echo.body, '{"a":1}')
  assert.equal(echo.xff, '127.0.0.1')
  assert.equal(echo.proto, 'http')
  assert.equal(echo.host, 'mac.example')  // nginx sends $host: no port
})

test('well-known oauth paths are proxied', async () => {
  const r = await get('/.well-known/openid-configuration')
  assert.equal(JSON.parse(r.body).url, '/.well-known/openid-configuration')
})

// The API trusts these for rate limits and audit, so like nginx we overwrite, never pass through.
test('client-sent forwarding headers are overwritten', async () => {
  const r = await get('/api/health', { 'x-forwarded-for': '6.6.6.6', 'x-real-ip': '6.6.6.6',
    'cf-connecting-ip': '6.6.6.6', 'x-forwarded-proto': 'https' })
  const e = JSON.parse(r.body)
  assert.equal(e.xff, '127.0.0.1')
  assert.equal(e.realIp, '127.0.0.1')
  assert.equal(e.cf, undefined)
  assert.equal(e.proto, 'http')
})

test('range request returns 206 bytes 0-99/1000', async () => {
  const r = await get('/exercise-media/x.mp4', { range: 'bytes=0-99' })
  assert.equal(r.status, 206)
  assert.equal(r.headers['content-range'], 'bytes 0-99/1000')
  assert.equal(r.body.length, 100)
  assert.equal(r.headers['content-type'], 'video/mp4')
  assert.equal(r.headers['accept-ranges'], 'bytes')
})

test('open-ended range returns the rest', async () => {
  const r = await get('/exercise-media/x.mp4', { range: 'bytes=900-' })
  assert.equal(r.status, 206)
  assert.equal(r.headers['content-range'], 'bytes 900-999/1000')
  assert.equal(r.body.length, 100)
})

test('unsatisfiable range gives 416', async () => {
  assert.equal((await get('/exercise-media/x.mp4', { range: 'bytes=5000-' })).status, 416)
})

test('traversal is refused', async () => {
  for (const p of ['/../package.json', '/%2e%2e/package.json', '/assets/..%2f..%2fpackage.json']) {
    const r = await get(p)
    assert.notEqual(r.status, 200, p)
    assert.ok(!r.body.toString().includes('secret'), p)
  }
})

test('api down gives 502', async () => {
  await new Promise(r => api.close(r))
  assert.equal((await get('/api/health')).status, 502)
})

test('listens on 127.0.0.1 only', async () => {
  const ext = Object.values(os.networkInterfaces()).flat().find(i => i.family === 'IPv4' && !i.internal)
  if (!ext) return  // no external interface on this machine
  const ok = await new Promise(r => net.connect(webPort, ext.address).on('connect', function () { this.end(); r(true) }).on('error', () => r(false)))
  assert.equal(ok, false)
})
