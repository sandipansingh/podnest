import { expect, test } from 'vitest'
import { keyPageOf } from './host'

test.each([
  ['git@github.com:acme/web.git', 'https://github.com/acme/web/settings/keys'],
  ['ssh://git@github.com/acme/web', 'https://github.com/acme/web/settings/keys'],
  ['git@github.com.bad.example:acme/web.git', undefined],
  ['git@git.example:acme/web.git', undefined],
  ['git@github.com:acme/web/../../x', undefined],
])('%s', (repo, page) => {
  expect(keyPageOf(repo)).toBe(page)
})
