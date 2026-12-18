// Check a small, portable subset of mobile layouts and print a static SVG.
import { readFile } from 'node:fs/promises'
import { resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

const actions = /^(?:[A-Z0-9]|F(?:[1-9]|1[0-2])|Esc|Enter|Space|Tab|Home|End|PgUp|PgDn|WheelUp|WheelDown|MouseLeft|MouseRight|←|↑|↓|→)$/
const text = value => typeof value === 'string' && value.trim().length > 0 &&
  value.length <= 48 && !/[\u0000-\u001f\u007f]/u.test(value)
const escape = value => value.replaceAll('&', '&amp;').replaceAll('<', '&lt;').replaceAll('>', '&gt;')

export function preview(layout) {
  if (!layout || !text(layout.name) || !text(layout.id) || layout.pad !== false ||
      layout.image !== 0 || layout.swipeRule !== 'desktop' ||
      !Array.isArray(layout.keys) || layout.keys.length < 1 || layout.keys.length > 256) {
    throw new Error('Expected a desktop-style keyboard layout with 1–256 buttons')
  }
  const buttons = layout.keys.map((row, index) => {
    const fail = () => { throw new Error('Invalid or out-of-bounds button #' + (index + 1)) }
    if (!Array.isArray(row) || row.length !== 6) fail()
    const [label, action, x, y, w, h] = row
    if (!text(label) || !text(action) || !actions.test(action) ||
        ![x, y, w, h].every(Number.isFinite) || w < 0.005 || h < 0.005 ||
        x < w / 2 || x > 1 - w / 2 || y < h / 2 || y > 1 - h / 2) fail()
    const width = Math.round(w * 1585), height = Math.round(h * 732)
    const size = Math.max(5, Math.min(36, Math.floor(height * 0.42), Math.floor(width / (label.length + 1))))
    return `<g transform="translate(${Math.round(x * 1585)} ${Math.round(y * 732)})">
    <title>${escape(action)}</title>
    <rect x="${-width / 2}" y="${-height / 2}" width="${width}" height="${height}" rx="22" fill="#284681" stroke="#86adee" stroke-width="2"/>
    <text font-size="${size}" dy=".35em">${escape(label)}</text>
  </g>`
  })
  return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1585 732" role="img">
  <title>${escape(layout.name)}</title>
  <rect width="1585" height="732" rx="34" fill="#101934"/>
  <g font-family="sans-serif" fill="white" text-anchor="middle">${buttons.join('\n  ')}</g>
</svg>`
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    if (process.argv.length !== 3) throw new Error('Usage: node tools/layout.mjs community/slides.json')
    const raw = await readFile(process.argv[2], 'utf8')
    if (Buffer.byteLength(raw) > 262144) throw new Error('Layout too large')
    console.log(preview(JSON.parse(raw)))
  } catch (err) {
    console.error('FAILED · ' + err.message)
    process.exitCode = 1
  }
}
