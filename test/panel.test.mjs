// Checks on the tray panel page (app/assets/panel.html) that need no browser.
// Run: node --test test/
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'

const html = readFileSync(new URL('../app/assets/panel.html', import.meta.url), 'utf8')
const script = html.slice(html.indexOf('<script>'), html.lastIndexOf('</script>'))

test('every action the tray can send has a handler', () => {
  for (const id of ['open', 'restart', 'start', 'log', 'phone', 'install', 'quit', 'uninstall', 'settings']) {
    assert.match(script, new RegExp(`['"]${id}['"]`), `no handling of "${id}"`)
  }
})

test('reduced motion turns movement into short fades', () => {
  assert.match(html, /@media\s*\(prefers-reduced-motion:\s*reduce\)/)
})

test('no move lasts more than 400 ms', () => {
  // The restart spinner loops until the restart ends: it's an indicator, not a move that finishes.
  const lines = html.split('\n').filter((l) => !/\bspin\b/.test(l))
  const durations = [...lines.join('\n').matchAll(/(\d+)ms/g)].map((m) => Number(m[1]))
  assert.ok(durations.length > 0)
  for (const d of durations) assert.ok(d <= 400, `${d}ms is too slow`)
})

test('Enter presses the focused button, so Restart and Install still ask first', () => {
  assert.match(script, /key\s*===\s*['"]Enter['"]/)
  assert.match(html, /Restart now\?/)
  assert.match(html, /Install \$\{v\} now\? openGym can't be reached for about a minute\./)
  assert.match(html, /Install now/)
  // Only the confirm's own button sends what was asked.
  assert.equal((script.match(/send\(asking\)/g) || []).length, 1)
  assert.doesNotMatch(script, /send\(['"](restart|install)['"]\)/)
})

test('the window is sized from the layout height, never a mid-animation (scaled) one, and never scrolls', () => {
  // getBoundingClientRect includes the opening scale(.94): the window came out short, with scroll bars.
  assert.match(script, /send\('size:' \+ Math\.ceil\(\$\('panel'\)\.offsetHeight\)/)
  assert.doesNotMatch(script, /getBoundingClientRect\(\)\.height/)
  assert.match(html, /html, body \{[^}]*overflow: hidden/)
})

test('the size is sent at once, not on an animation frame: the window is hidden until it arrives', () => {
  // Hidden web views pause animation frames, so a size sent from one would never show the panel.
  assert.match(script, /function size\(\) \{ send\('size:'/)
})

test('a held Enter never answers the restart question it opened', () => {
  assert.match(script, /e\.key === 'Enter' && e\.repeat\) return e\.preventDefault\(\)/)
})

test('screen readers: the restart buttons carry the question, row buttons name their row', () => {
  assert.match(html, /id="confirm-now"[^>]*aria-describedby="ask"/)
  assert.match(html, /id="ask"/)
  assert.match(script, /aria-label', `\$\{r\.action\.label\} \(\$\{r\.label\}\)`/)
})

test('a refresh that changes nothing rewrites nothing in the live status band', () => {
  assert.match(script, /text\(\$\('title'\), s\.title\)/)
  assert.match(script, /text\(\$\('sub'\), extra\.busy \|\| s\.sub\)/)
})

test('second-row buttons are kept by action, so focus keeps its meaning', () => {
  assert.match(script, /oldSecond\.get\(b\.id\)/)
})

test('Esc closes the panel', () => {
  assert.match(script, /key\s*===\s*['"]Escape['"]/)
  assert.match(script, /send\(['"]close['"]\)/)
})

test('nothing is loaded from the network', () => {
  assert.doesNotMatch(html, /(src|href)=["']https?:/)
  assert.doesNotMatch(html, /@import|fetch\(/)
})

test('animations play on change only: render compares with the previous state; no staggered entrances', () => {
  assert.match(script, /prev/)
  assert.doesNotMatch(html, /animation-delay|transition-delay|stagger/)
})
