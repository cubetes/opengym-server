// server.js listens on every network interface; force 127.0.0.1 so Tailscale serve is the only way in.
const net = require('node:net')
const listen = net.Server.prototype.listen
net.Server.prototype.listen = function (port, ...rest) {
  return typeof port === 'number' ? listen.call(this, port, '127.0.0.1', ...rest) : listen.call(this, port, ...rest)
}

// Resolve the optional Claude Agent SDK from OPENGYM_COACH_RUNTIME (downloaded on demand outside the bundle).
const runtime = process.env.OPENGYM_COACH_RUNTIME
if (runtime) {
  const { registerHooks } = require('node:module')
  const path = require('node:path')
  const { pathToFileURL } = require('node:url')
  if (typeof registerHooks === 'function') {
    const base = pathToFileURL(path.join(runtime, '_')).href
    registerHooks({
      resolve(specifier, context, nextResolve) {
        if (specifier === '@anthropic-ai/claude-agent-sdk' || specifier.startsWith('@anthropic-ai/claude-agent-sdk/')) {
          try {
            return nextResolve(specifier, { ...context, parentURL: base })
          } catch {}
        }
        return nextResolve(specifier, context)
      },
    })
  }
}
