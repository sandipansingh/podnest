import { expect, test } from 'vitest'
import { choose, mayMissHidden, pack, type Picked, withoutTop } from './pack'

const picked = (path: string, text = 'x'): Picked => ({ path, file: new File([text], 'a') })
const paths = (all: Picked[]) => all.map(({ path }) => path)

test('the folder that was chosen is the top, and is not part of a name', () => {
  expect(withoutTop([picked('shop/a.txt'), picked('shop/src/b.txt')])).toMatchObject({
    name: 'shop',
    files: [{ path: 'a.txt' }, { path: 'src/b.txt' }],
  })
  const two = [picked('a.txt'), picked('src/b.txt')]
  expect(withoutTop(two)).toEqual({ files: two })
  // A file alone is not a folder.
  expect(withoutTop([picked('index.html')])).toMatchObject({ files: [{ path: 'index.html' }] })
})

test('what never belongs on a server stays here', async () => {
  const { files, secrets } = await choose([
    picked('index.js'),
    picked('.git/config'),
    picked('web/node_modules/left/index.js'),
    picked('.podnest/link.json'),
    picked('web/.DS_Store'),
    picked('.env'),
    picked('web/.env.local'),
    picked('.env.example'),
  ])
  expect(paths(files)).toEqual(['.env.example', 'index.js'])
  expect(secrets).toEqual(['.env', 'web/.env.local'])
})

test('upper and lower case matter in rules, but not for what must stay here', async () => {
  const { files, secrets, noted } = await choose([
    picked('.gitignore', 'Build\n'),
    picked('build/a.js'),
    picked('.Git/config'),
    picked('.ENV'),
    picked('.env.production'),
    picked('.env.example'),
  ])
  expect(paths(files)).toEqual(['.env.example', '.env.production', '.gitignore', 'build/a.js'])
  expect(secrets).toEqual(['.ENV'])
  expect(noted).toEqual(['.env.production'])
})

test('.gitignore and .podnestignore count, also in folders further down', async () => {
  const { files } = await choose([
    picked('.gitignore', 'dist/\n*.log\n!keep.log\n'),
    picked('.podnestignore', '/docs\n'),
    picked('dist/main.js'),
    picked('docs/a.md'),
    picked('web/docs/a.md'),
    picked('a.log'),
    picked('keep.log'),
    picked('web/.gitignore', '/tmp\n!a.log\n'),
    picked('web/tmp/x'),
    picked('web/a.log'),
    picked('tmp/x'),
  ])
  expect(paths(files)).toEqual([
    '.gitignore',
    '.podnestignore',
    'keep.log',
    'tmp/x',
    'web/.gitignore',
    'web/a.log',
    'web/docs/a.md',
  ])
})

/** Reads names, modes and contents from an archive, as the server does. */
async function read(packed: Blob) {
  const stream = packed.stream().pipeThrough(new DecompressionStream('gzip'))
  const all = new Uint8Array(await new Response(stream).arrayBuffer())
  expect(all.length % 512).toBe(0)
  const text = (from: number, to: number) => new TextDecoder().decode(all.slice(from, to))
  const found: { path: string; mode: string; content: string }[] = []
  let long: string | undefined
  for (let at = 0; all[at];) {
    const field = (from: number, length: number) =>
      text(at + from, at + from + length).replace(/\0.*$/s, '')
    const sum = all
      .slice(at, at + 512)
      .reduce((total, byte, index) => total + (index >= 148 && index < 156 ? 32 : byte), 0)
    expect(parseInt(field(148, 8), 8)).toBe(sum)
    const size = parseInt(field(124, 12), 8)
    const content = text(at + 512, at + 512 + size)
    if (field(156, 1) === 'L') long = content.replace(/\0$/, '')
    else {
      found.push({ path: long ?? field(0, 100), mode: field(100, 8), content })
      long = undefined
    }
    at += 512 + Math.ceil(size / 512) * 512
  }
  return found
}

test('the archive holds the files, with long names and which ones are programs', async () => {
  const long = `${'folder/'.repeat(20)}über.txt`
  const packed = await pack([
    picked('index.html', 'hello'),
    picked('empty', ''),
    picked('start.sh', '#!/bin/sh\n'),
    picked(long, 'y'.repeat(600)),
  ])
  expect(await read(packed)).toEqual([
    { path: 'index.html', mode: '0000644', content: 'hello' },
    { path: 'empty', mode: '0000644', content: '' },
    { path: 'start.sh', mode: '0000755', content: '#!/bin/sh\n' },
    { path: long, mode: '0000644', content: 'y'.repeat(600) },
  ])
})

test('a folder from Safari may miss its hidden files, unless one is there', () => {
  const apple = 'Apple Computer, Inc.'
  expect(mayMissHidden([picked('shop/a.txt')], apple)).toBe(true)
  expect(mayMissHidden([picked('shop/a.txt')], 'Google Inc.')).toBe(false)
  expect(mayMissHidden([picked('shop/a.txt'), picked('shop/.gitignore')], apple)).toBe(false)
  // Files that were chosen one by one are all there.
  expect(mayMissHidden([picked('a.txt')], apple)).toBe(false)
})
