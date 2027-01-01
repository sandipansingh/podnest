import { expect, test } from 'vitest'
import { downloadUrl, fileHint, kindOf, problemOf, readHint } from './file'

test('each kind of database says which files it reads', () => {
  expect(fileHint('postgres')).toContain('pg_dump')
  expect(fileHint('mongodb')).toContain('mongodump --archive')
  expect(fileHint(kindOf('PostgreSQL'))).toContain('pg_dump')
  expect(fileHint(kindOf('MariaDB'))).toContain('mariadb-dump')
  expect(fileHint('something-new')).toMatch(/^Only a backup that you downloaded from Podnest/)
})

test('a download says what the file is and how to read it', () => {
  const of = (engine: string) => readHint({ kind: 'database', engine })
  expect(of('postgres')?.what).toContain('not text')
  expect(of('postgres')?.command).toContain('pg_restore')
  expect(readHint({ kind: 'app' })?.command).toContain('tar')
  expect(readHint({ kind: 'compose' })?.command).toContain('tar')
  expect(readHint({ kind: 'compose', part: 'db' })?.what).toContain('.sql.gz')
  expect(of('something-new')).toBeUndefined()
  expect(readHint(undefined)).toBeUndefined()
})

test('a refused file says why, also when something else than Podnest answers', () => {
  const answer = { error: { code: 'invalid', message: 'The file is empty.', field: 'file' } }
  expect(problemOf(JSON.stringify(answer))).toMatchObject({
    code: 'invalid',
    message: 'The file is empty.',
    field: 'file',
  })
  for (const other of ['<h1>413 Request Entity Too Large</h1>', '', '{"error":{}}', 'null']) {
    expect(problemOf(other).message).toContain('did not arrive')
  }
})

test('the address of a download holds only the ID', () => {
  expect(downloadUrl('bak_1')).toBe('/api/v1/backups/bak_1/download')
  expect(downloadUrl('a/../b')).toBe('/api/v1/backups/a%2F..%2Fb/download')
})
