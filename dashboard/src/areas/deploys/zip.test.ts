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

test('what is not a whole zip is refused in words', async () => {
  const damaged = /damaged/
  await expect(unzip(file(bytes().slice(0, 60)))).rejects.toThrow(damaged)
  await expect(unzip(new File(['not a zip'], 'a.zip'))).rejects.toThrow(damaged)
})
