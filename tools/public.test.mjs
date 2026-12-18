import test from 'node:test'
import assert from 'node:assert/strict'
import { readFile } from 'node:fs/promises'
import { createHash } from 'node:crypto'
import { authenticate, readFeed, checkFile } from './verify.mjs'
import { preview } from './layout.mjs'

const file = name => new URL('../' + name, import.meta.url)
const load = name => readFile(file(name), 'utf8')

test('all five signed manifests agree with the GitHub checksums', async () => {
  const { entries, version } = await readFeed()
  assert.equal(entries.size, 5)
  const sums = (await load('releases/v' + version + '/SHA256SUMS.txt')).split(/\r?\n/)
  for (const [name, m] of entries) assert.ok(sums.includes(m.sha256 + '  ' + name))
})

test('a single added byte breaks the signature', async () => {
  const bytes = await readFile(file('update/queqiao-update.json'))
  const signature = await load('update/queqiao-update.json.sig')
  assert.throws(() => authenticate(Buffer.concat([bytes, Buffer.from(' ')]), signature), /signature/)
})

test('reject mismatched and malformed signatures', async () => {
  const bytes = await readFile(file('update/queqiao-update.json'))
  const other = await load('update/queqiao-update-apk.json.sig')
  for (const sig of [other, 'xyz', '00'.repeat(64)]) {
    assert.throws(() => authenticate(bytes, sig), /signature/)
  }
})

test('a size mismatch or a wrong hash fails', async () => {
  const path = file('community/slides.json')
  const bytes = await readFile(path)
  const sha256 = createHash('sha256').update(bytes).digest('hex')
  assert.equal(await checkFile(path, { size: bytes.length, sha256 }), sha256)
  await assert.rejects(checkFile(path, { size: bytes.length + 1, sha256 }), /size/)
  await assert.rejects(checkFile(path, { sha256: '0'.repeat(64) }), /SHA-256/)
})

for (const name of ['slides', 'reading']) {
  test(name + ' preview matches its layout', async () => {
    const layout = JSON.parse(await load('community/' + name + '.json'))
    const saved = await load('community/' + name + '.svg')
    assert.equal(preview(layout), saved.replaceAll('\r\n', '\n').trim())
  })
}

test('reject unknown actions and invalid geometry', async () => {
  const s = JSON.parse(await load('community/slides.json'))
  for (const [i, value] of [[1, 'unknown'], [2, 1.2], [3, null], [4, -1], [5, 0]]) {
    const copy = structuredClone(s)
    copy.keys[0][i] = value
    assert.throws(() => preview(copy), /button #1/)
  }
})

test('labels are always text in SVG', async () => {
  const s = JSON.parse(await load('community/slides.json'))
  s.keys[0][0] = '<b>&'
  assert.match(preview(s), /&lt;b&gt;&amp;/)
})
