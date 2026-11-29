// openGym Server's web front: serves the built web page and proxies the API, in place of the nginx
// container upstream uses (web/nginx.conf.template, BASE_PATH ""). Node stdlib only.
// Env: WEB_PORT (8080), PORT = API port (3000), DIST = absolute path of the built page.
// csp.txt beside this file holds upstream's Content-Security-Policy (written by build/prepare-server.sh).
import http from 'node:http'
import fs from 'node:fs'
import path from 'node:path'
import { fileURLToPath } from 'node:url'

const WEB_PORT = Number(process.env.WEB_PORT || 8080)
const API_PORT = Number(process.env.PORT || 3000)
const DIST = path.resolve(process.env.DIST || '')
// The exercise media are not shipped in the app (their licence): the app downloads them from
// openGym's GitHub into this folder on first run.
const MEDIA = path.resolve(process.env.MEDIA || path.join(DIST, 'exercise-media'))
const CSP = fs.readFileSync(path.join(path.dirname(fileURLToPath(import.meta.url)), 'csp.txt'), 'utf8').trim()

const TYPES = {
  '.html': 'text/html; charset=utf-8', '.js': 'text/javascript; charset=utf-8', '.mjs': 'text/javascript; charset=utf-8',
  '.css': 'text/css; charset=utf-8', '.json': 'application/json', '.webmanifest': 'application/manifest+json',
  '.md': 'text/markdown; charset=utf-8', '.txt': 'text/plain; charset=utf-8', '.png': 'image/png',
  '.jpg': 'image/jpeg', '.jpeg': 'image/jpeg', '.webp': 'image/webp', '.avif': 'image/avif', '.gif': 'image/gif', '.svg': 'image/svg+xml',
  '.ico': 'image/x-icon', '.mp4': 'video/mp4', '.webm': 'video/webm', '.woff2': 'font/woff2', '.woff': 'font/woff',
}
const PROXIED = /^\/api\/|^\/\.well-known\/(oauth-authorization-server|oauth-protected-resource|openid-configuration)/

function security(res) {
  res.setHeader('X-Frame-Options', 'DENY')
  res.setHeader('X-Content-Type-Options', 'nosniff')
  res.setHeader('Referrer-Policy', 'same-origin')
  res.setHeader('Content-Security-Policy', CSP)
}

function proxy(req, res) {
  const headers = { ...req.headers }
  const peer = String(req.socket.remoteAddress || '').replace(/^::ffff:/, '')
  // Overwrite, never pass through: the API trusts these for rate limits and the audit log.
  delete headers['cf-connecting-ip']
  headers['x-forwarded-for'] = peer
  headers['x-real-ip'] = peer
  headers['x-forwarded-proto'] = 'http'
  if (headers.host) headers.host = headers.host.replace(/:\d+$/, '')  // nginx's $host has no port
  const up = http.request({ host: '127.0.0.1', port: API_PORT, method: req.method, path: req.url, headers }, r => {
    res.writeHead(r.statusCode, r.headers)
    r.pipe(res)
  })
  up.on('error', () => { if (!res.headersSent) { res.writeHead(502); res.end('Bad gateway') } else res.destroy() })
  req.pipe(up)
}

function sendFile(req, res, file, stat) {
  const ext = path.extname(file).toLowerCase()
  res.setHeader('Content-Type', TYPES[ext] || 'application/octet-stream')
  res.setHeader('Accept-Ranges', 'bytes')
  const urlPath = req.url.split('?')[0]
  // The media's licence: no other site may embed them (nginx sends this on the whole folder).
  if (urlPath.startsWith('/exercise-media/')) res.setHeader('Cross-Origin-Resource-Policy', 'same-origin')
  if (/^\/assets\/[^/]+-[A-Za-z0-9_-]+\.(js|css)$/.test(urlPath)) {
    res.setHeader('Cache-Control', 'public, max-age=31536000, immutable')
  } else if (['.png', '.jpg', '.jpeg', '.gif', '.ico', '.svg', '.woff', '.woff2', '.webp', '.avif', '.mp4'].includes(ext)) {
    res.setHeader('Cache-Control', 'public, max-age=2592000, immutable')
  } else if (['.js', '.css', '.json', '.html'].includes(ext)) {
    res.setHeader('Cache-Control', 'no-cache, must-revalidate')
  }
  const m = /^bytes=(\d*)-(\d*)$/.exec(req.headers.range || '')
  if (m && (m[1] || m[2])) {
    // iPhone Safari only plays video served with byte ranges.
    let start = m[1] ? Number(m[1]) : stat.size - Number(m[2])
    let end = m[1] && m[2] ? Math.min(Number(m[2]), stat.size - 1) : stat.size - 1
    if (start < 0) start = 0
    if (start >= stat.size || start > end) {
      res.writeHead(416, { 'Content-Range': `bytes */${stat.size}` })
      return res.end()
    }
    res.writeHead(206, { 'Content-Range': `bytes ${start}-${end}/${stat.size}`, 'Content-Length': end - start + 1 })
    if (req.method === 'HEAD') return res.end()
    return fs.createReadStream(file, { start, end }).pipe(res)
  }
  res.writeHead(200, { 'Content-Length': stat.size })
  if (req.method === 'HEAD') return res.end()
  fs.createReadStream(file).pipe(res)
}

function statFile(p) {
  try { const s = fs.statSync(p); return s.isFile() ? s : null } catch { return null }
}

http.createServer((req, res) => {
  security(res)
  const [rawPath, query] = req.url.split(/\?(.*)/s)
  if (PROXIED.test(rawPath)) return proxy(req, res)
  if (req.method !== 'GET' && req.method !== 'HEAD') { res.writeHead(405); return res.end() }
  let rel
  try { rel = decodeURIComponent(rawPath) } catch { res.writeHead(400); return res.end() }
  const clean = path.posix.normalize('/' + rel)
  const inMedia = clean.startsWith('/exercise-media/')
  const base = inMedia ? MEDIA : DIST
  const file = path.resolve(base, '.' + (inMedia ? clean.slice('/exercise-media'.length) : clean))
  if (file !== base && !file.startsWith(base + path.sep)) { res.writeHead(404); return res.end() }
  // nginx: try_files $uri $uri/ @root  →  the file, the folder's index.html, else 302 to /.
  let stat = statFile(file), target = file
  if (!stat) { target = path.join(file, 'index.html'); stat = statFile(target) }
  if (!stat) { res.writeHead(302, { Location: '/' + (query ? '?' + query : '') }); return res.end() }
  sendFile(req, res, target, stat)
}).listen(WEB_PORT, '127.0.0.1')
