import { expect, test } from 'vitest'
import { unzip } from './zip'

/** Made with Python: `site/index.html` ("hello" 40 times, packed) and `site/run.sh` (stored). */
const ZIP =
  'UEsDBBQAAAAAAAAAIVwAAAAAAAAAAAAAAAAFAAAAc2l0ZS9QSwMEFAAAAAgAAAAhXOFQ0wAKAAAAyAAAAA8AAABzaXRlL2luZGV4Lmh0bWzLSM3Jyc8Y+gQAUEsDBBQAAAAAAAAAIVwdnfsECgAAAAoAAAALAAAAc2l0ZS9ydW4uc2gjIS9iaW4vc2gKUEsDBBQAAAAAAAAAIVyDFtyMAQAAAAEAAAAaAAAAX19NQUNPU1gvc2l0ZS8uX2luZGV4Lmh0bWx4UEsBAhQDFAAAAAAAAAAhXAAAAAAAAAAAAAAAAAUAAAAAAAAAAAAAAIABAAAAAHNpdGUvUEsBAhQDFAAAAAgAAAAhXOFQ0wAKAAAAyAAAAA8AAAAAAAAAAAAAAIABIwAAAHNpdGUvaW5kZXguaHRtbFBLAQIUAxQAAAAAAAAAIVwdnfsECgAAAAoAAAALAAAAAAAAAAAAAACAAVoAAABzaXRlL3J1bi5zaFBLAQIUAxQAAAAAAAAAIVyDFtyMAQAAAAEAAAAaAAAAAAAAAAAAAACAAY0AAABfX01BQ09TWC9zaXRlLy5faW5kZXguaHRtbFBLBQYAAAAABAAEAPEAAADGAAAAAAA='

const file = (bytes: Uint8Array<ArrayBuffer>) => new File([bytes], 'site.zip')
const bytes = () => Uint8Array.from(atob(ZIP), (one) => one.charCodeAt(0))

test('a zip gives its files, without what a Mac adds', async () => {
  const all = await unzip(file(bytes()))
  const texts = await Promise.all(all.map(async (one) => [one.path, await one.file.text()]))
  expect(texts).toEqual([
    ['site/index.html', 'hello'.repeat(40)],
    ['site/run.sh', '#!/bin/sh\n'],
  ])
})

/** The zip above with other bytes. `part` finds the place, and `at` counts from there. */
function changed(part: string, at: number, to: number[]) {
  const all = bytes()
  const start = String.fromCharCode(...all).indexOf(part)
  expect(start).toBeGreaterThan(-1)
  all.set(to, start + at)
  return file(all)
}
/** The list at the end tells about each file. This finds the entry of the stored one. */
const listed = (() => {
  const text = String.fromCharCode(...bytes())
  return text.lastIndexOf('PK\x01\x02', text.lastIndexOf('site/run.sh'))
})()
const inList = (at: number, to: number[]) => {
  const all = bytes()
  all.set(to, listed + at)
  return file(all)
}

test('what is not a whole zip is refused in words', async () => {
  const damaged = /damaged/
  await expect(unzip(file(bytes().slice(0, 60)))).rejects.toThrow(damaged)
  await expect(unzip(new File(['not a zip'], 'a.zip'))).rejects.toThrow(damaged)
  // One letter of a file, and a size that is too small.
  await expect(unzip(changed('#!/bin/sh', 2, [65]))).rejects.toThrow(damaged)
  await expect(unzip(inList(20, [3]))).rejects.toThrow(damaged)
  await expect(unzip(inList(24, [3]))).rejects.toThrow(damaged)
})

test('a zip that is too big unpacked is refused before it is unpacked', async () => {
  await expect(unzip(inList(24, [0, 0, 0, 0x50]))).rejects.toThrow(/too big/)
})

test('links and names that lead out are refused', async () => {
  await expect(unzip(inList(40, [0xff, 0xa1]))).rejects.toThrow(/link/)
  const name = (text: string) =>
    inList(
      46,
      [...text].map((one) => one.charCodeAt(0)),
    )
  await expect(unzip(name('../'))).rejects.toThrow(/leads out/)
  await expect(unzip(name('/'))).rejects.toThrow(/leads out/)
  expect((await unzip(name('./te/')))[1]!.path).toBe('te/run.sh')
})
