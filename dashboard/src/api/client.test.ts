import { afterEach, expect, test, vi } from 'vitest'
import { ApiError, client } from './client'

const answer = (status: number, body: string) =>
  vi.stubGlobal(
    'fetch',
    vi.fn(async () => new Response(body, { status })),
  )

afterEach(() => vi.unstubAllGlobals())

const failure = async () => {
  const result = client.GET('/projects', { baseUrl: 'http://podnest.test/api/v1' })
  return result.then(
    () => undefined,
    (error: unknown) => error as ApiError,
  )
}

test('an error keeps its code, message and field', async () => {
  answer(400, '{"error":{"code":"invalid","message":"The name is empty.","field":"name"}}')
  const error = await failure()
  expect(error).toBeInstanceOf(ApiError)
  expect(error).toMatchObject({ code: 'invalid', message: 'The name is empty.', field: 'name' })
})

test('an answer that is not from Podnest still gets a clear message', async () => {
  answer(502, '<html>Bad gateway</html>')
  expect(await failure()).toMatchObject({ code: 'unreachable', field: undefined })
})
