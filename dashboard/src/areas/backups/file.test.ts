import { expect, test } from 'vitest'
import { downloadUrl, fileHint, problemOf } from './file'

test('each kind of database says which files it reads', () => {
  expect(fileHint('postgres')).toContain('pg_dump')
  expect(fileHint('mongodb')).toContain('mongodump --archive')
  expect(fileHint('something-new')).toMatch(/^Only a backup that you downloaded from Podnest/)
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
