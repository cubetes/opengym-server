// Checks on the settings page (app/assets/settings.html) that need no browser.
// Run: node --test test/
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'

const html = readFileSync(new URL('../app/assets/settings.html', import.meta.url), 'utf8')
const script = html.slice(html.indexOf('<script>'), html.lastIndexOf('</script>'))
const rust = readFileSync(new URL('../app/src/settings.rs', import.meta.url), 'utf8')
const form = rust.slice(rust.indexOf('pub const FORM'), rust.indexOf('];', rust.indexOf('pub const FORM')))
const nutForm = rust.slice(rust.indexOf('pub const NUTRITION_FORM'), rust.indexOf('];', rust.indexOf('pub const NUTRITION_FORM')))
const rustKeys = [...form.matchAll(/\("([A-Z_]+)", Kind::/g)].map((m) => m[1])
const nutKeys = [...nutForm.matchAll(/\("([A-Z_]+)", Kind::/g)].map((m) => m[1])
const nutId = (k) => (k === 'SESSION_DAYS' ? 'NUT_SESSION_DAYS' : k)

test('the page shows exactly the settings the tray accepts, in the same order', () => {
  const pageKeys = JSON.parse(script.match(/const KEYS = (\[[^\]]*\])/)[1].replaceAll("'", '"'))
  const pageNutKeys = JSON.parse(script.match(/const NUTRITION_KEYS = (\[[^\]]*\])/)[1].replaceAll("'", '"'))
  assert.ok(rustKeys.length > 0 && nutKeys.length > 0)
  assert.deepEqual(pageKeys, rustKeys)
  assert.deepEqual(pageNutKeys, nutKeys)
  for (const k of rustKeys) assert.match(html, new RegExp(`id="${k}"`), `no control for ${k}`)
  for (const k of nutKeys) assert.match(html, new RegExp(`id="${nutId(k)}"`), `no control for nutrition ${k}`)
})

test('the page checks days with the same limits as the tray', () => {
  for (const [k, lo, hi] of [...form.matchAll(/\("([A-Z_]+)", Kind::Days \{ min: (\d+), max: (\d+)/g)].map((m) => [m[1], m[2], m[3]])) {
    assert.match(script, new RegExp(`${k}: \\[${lo}, ${hi}\\]`), `${k} limits differ`)
  }
  const max = form.match(/"RP_NAME", Kind::Text \{ max: (\d+)/)[1]
  assert.match(html, new RegExp(`id="RP_NAME" maxlength="${max}"`))
  assert.match(script, new RegExp(`length > ${max}\\)`))
})

test('every control has a label, and its help is read with it', () => {
  for (const k of rustKeys) {
    assert.match(html, new RegExp(`<label for="${k}">`), `${k} has no label`)
    assert.match(html, new RegExp(`id="${k}"[^>]*aria-describedby="${k}-help`), `${k} has no description`)
  }
  for (const k of nutKeys) {
    const id = nutId(k)
    assert.match(html, new RegExp(`<label for="${id}">`), `${id} has no label`)
    assert.match(html, new RegExp(`id="${id}"[^>]*aria-describedby="${id}-help`), `${id} has no description`)
  }
  assert.match(html, /role="switch"/)
})

test('every message the tray handles is sent, and the tray\'s calls exist', () => {
  for (const m of ['ready', 'close', 'admin', 'file', 'file-nutrition', 'coach-runtime-install', 'coach-runtime-remove']) assert.match(script, new RegExp(`['"]${m}['"]`), `never sends ${m}`)
  assert.match(script, /send\('save:' \+ JSON\.stringify\(/)
  assert.match(script, /const h = Math\.ceil\(\$\('page'\)\.offsetHeight\)/)
  assert.match(script, /send\('size:' \+ h\)/)
  for (const f of ['render', 'saved', 'requestClose', 'coachRuntimeProgress', 'coachRuntimeDone']) assert.match(script, new RegExp(`window\\.${f} = function`))
})

test('saving asks first; only the question\'s own button sends the save', () => {
  assert.match(html, /Restart openGym to apply\?/)
  assert.equal((script.match(/send\('save:'/g) || []).length, 1)
  assert.match(script, /\$\('save-now'\)\.addEventListener\('click'/)
})

test('unsaved changes are never dropped without asking', () => {
  assert.match(html, /Discard your changes\?/)
  assert.match(script, /mode\('discard'\)/)
  assert.match(script, /key === 'Escape'/)
  assert.match(script, /e\.key === 'Enter' && e\.repeat\) return e\.preventDefault\(\)/)
})

test('the window stays hidden until it has values to show', () => {
  assert.match(script, /if \(base && h !== sent\)/)
})

test('reduced motion, no long moves, nothing staggered', () => {
  assert.match(html, /@media\s*\(prefers-reduced-motion:\s*reduce\)/)
  const lines = html.split('\n').filter((l) => !/\bspin\b/.test(l))
  for (const d of [...lines.join('\n').matchAll(/(\d+)ms/g)].map((m) => Number(m[1]))) assert.ok(d <= 400, `${d}ms is too slow`)
  assert.doesNotMatch(html, /animation-delay|transition-delay|stagger/)
})

test('nothing is loaded from the network, and values are never parsed as HTML', () => {
  assert.doesNotMatch(html, /(src|href)=["']https?:/)
  assert.doesNotMatch(html, /@import|fetch\(/)
  assert.doesNotMatch(script, /innerHTML|insertAdjacentHTML|outerHTML/)
})
