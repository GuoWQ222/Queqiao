// Offline release checks. No network, installer execution, or npm dependencies.
import { createHash, createPublicKey, verify } from 'node:crypto'
import { createReadStream } from 'node:fs'
import { readFile, stat } from 'node:fs/promises'
import { basename, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

const root = fileURLToPath(new URL('../', import.meta.url))
const rawKey = '816a700b5eb3be714124368e8748ad214749628f330d43b2e64ad6130b98f0aa'
const publicKey = createPublicKey({
  key: Buffer.from('302a300506032b6570032100' + rawKey, 'hex'),
  format: 'der', type: 'spki'
})
const platforms = {
  '': v => 'queqiao-setup-' + v + '.exe',
  '-pkg': v => 'Queqiao-' + v + '.pkg',
  '-deb': v => 'queqiao_' + v + '_amd64.deb',
  '-deb-arm64': v => 'queqiao_' + v + '_arm64.deb',
  '-rpm': v => 'queqiao-' + v + '-1.x86_64.rpm',
  '-apk': v => 'queqiao-' + v + '.apk'
}

export function authenticate(bytes, signature) {
  const hex = signature.trim()
  if (!/^[a-fA-F0-9]{128}$/.test(hex) ||
      !verify(null, bytes, publicKey, Buffer.from(hex, 'hex'))) {
    throw new Error('Invalid Ed25519 signature')
  }
  const m = JSON.parse(bytes.toString('utf8'))
  if (!/^\d+\.\d+\.\d+$/.test(m.version) ||
      !Number.isSafeInteger(m.size) || m.size < 1 ||
      !/^[0-9a-f]{64}$/.test(m.sha256)) {
    throw new Error('Invalid signed metadata')
  }
  return m
}

export async function readFeed() {
  const entries = new Map()
  let version
  for (const [suffix, name] of Object.entries(platforms)) {
    const file = resolve(root, 'update/queqiao-update' + suffix + '.json')
    const m = authenticate(await readFile(file), await readFile(file + '.sig', 'utf8'))
    version ??= m.version
    if (m.version !== version || m.installer !== name(version)) {
      throw new Error('Unexpected version or package in ' + basename(file))
    }
    entries.set(m.installer, m)
  }
  return { entries, version }
}

export async function checkFile(path, expected) {
  const info = await stat(path)
  if (!info.isFile() || (expected.size !== undefined && info.size !== expected.size)) {
    throw new Error('Not a regular file or unexpected size')
  }
  const hash = createHash('sha256')
  for await (const chunk of createReadStream(path)) hash.update(chunk)
  const actual = hash.digest('hex')
  if (actual !== expected.sha256) throw new Error('SHA-256 mismatch')
  return actual
}

async function main(args) {
  const { entries, version } = await readFeed()
  if (args.length === 1 && args[0] === '--manifests') {
    console.log('OK · v' + version + ' · ' + entries.size + ' Ed25519 signatures (no packages checked)')
    return
  }
  if (!args.length) throw new Error('Usage: node tools/verify.mjs <file> [file ...] | --manifests')
  const rows = await readFile(resolve(root, 'releases/v' + version + '/SHA256SUMS.txt'), 'utf8')
  for (const path of args) {
    const name = basename(path)
    let expected = entries.get(name)
    let method = 'Ed25519 + size + SHA-256'
    if (!expected) {
      const row = rows.split(/\r?\n/).find(line => line.slice(66) === name)
      if (!row || !['Queqiao-' + version + '.ipa', 'Queqiao-iPhone-iPad-Installation-Guide.pdf', 'Queqiao-privacy-video-source.zip'].includes(name)) {
        throw new Error('Unknown file. Keep the original GitHub asset name.')
      }
      expected = { sha256: row.slice(0, 64) }
      method = 'SHA-256 only · no signed manifest'
    }
    const hash = await checkFile(path, expected)
    console.log('OK · ' + name + ' · ' + method + '\n' + hash)
  }
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main(process.argv.slice(2)).catch(err => {
    console.error('FAILED · ' + err.message)
    process.exitCode = 1
  })
}
