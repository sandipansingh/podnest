import { expect, test } from 'vitest'
import { type Turn, toSend } from './talk'

const turn = (number: number, text = 'x'): Turn => ({
  question: `${text}${number}`,
  answer: { text: `answer ${number}`, steps: [] },
})

test('the conversation is sent with the new question last', () => {
  expect(toSend([turn(1)], 'And now?')).toEqual([
    { by: 'person', text: 'x1' },
    { by: 'assistant', text: 'answer 1' },
    { by: 'person', text: 'And now?' },
  ])
})

test('a question that failed is not sent again', () => {
  expect(toSend([{ question: 'lost' }], 'Again')).toEqual([{ by: 'person', text: 'Again' }])
})

test('what is too old for the server is left out', () => {
  const many = Array.from({ length: 60 }, (_, number) => turn(number))
  const sent = toSend(many, 'Now')
  expect(sent.length).toBeLessThanOrEqual(50)
  expect(sent[0]?.by).toBe('person')
  expect(sent.at(-2)?.text).toBe('answer 59')

  const long = toSend([turn(1, 'ü'.repeat(60_000)), turn(2)], 'Now')
  expect(long.map((said) => said.text)).toEqual(['x2', 'answer 2', 'Now'])
})
