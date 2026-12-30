import createFetchClient from 'openapi-fetch'
import createQueryClient from 'openapi-react-query'
import type { paths } from './schema'

/** Every failed request ends in one of these. */
export class ApiError extends Error {
  code: string
  /** The field of the request that is wrong. */
  field: string | undefined

  constructor(code: string, message: string, field?: string) {
    super(message)
    this.code = code
    this.field = field
  }
}

export const codeOf = (error: unknown) => (error instanceof ApiError ? error.code : undefined)

const lost = () => new ApiError('unreachable', 'Podnest does not answer. Try again in a moment.')

export const client = createFetchClient<paths>({
  baseUrl: '/api/v1',
  // Looked up for each request, so that tests can replace it.
  fetch: (request) => fetch(request),
})

client.use({
  async onResponse({ response }) {
    if (response.ok) return
    const body = await response.json().catch(() => undefined)
    const error = body?.error
    if (typeof error?.message !== 'string') throw lost()
    throw new ApiError(error.code, error.message, error.field ?? undefined)
  },
  onError: lost,
})

/**
 * Reads and changes data, with the types of the API:
 * `api.useQuery('get', '/projects')` and `api.useMutation('post', '/projects')`.
 */
export const api = createQueryClient(client)
