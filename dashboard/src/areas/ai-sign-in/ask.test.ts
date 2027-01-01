import { expect, test } from 'vitest'
import { askIn } from './ask'

const pack = (question: string) =>
  `?ask=${btoa(question).replaceAll('+', '-').replaceAll('/', '_').replaceAll('=', '')}`

test('the question of the AI app arrives unchanged', () => {
  const question = new URLSearchParams({
    client_id: 'abc',
    redirect_uri: 'https://ai.example/back?a=1',
    state: '12345678901234567890',
    code_challenge: 'x'.repeat(43),
    code_challenge_method: 'S256',
  })
  expect(askIn(pack(question.toString()))).toEqual(Object.fromEntries(question))
  expect(askIn(pack('state=%C3%A4%3F%3E'))?.state).toBe('ä?>')
})

test('a broken or missing question is none', () => {
  expect(askIn('')).toBeUndefined()
  expect(askIn('?ask=%%%')).toBeUndefined()
})
