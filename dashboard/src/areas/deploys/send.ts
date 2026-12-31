import { ApiError } from '../../api/client'
import { pack, type Picked } from './pack'

/**
 * Sends files to an app and deploys them. Gives the ID of the deploy. `onPart` hears how much has
 * arrived, from 0 to 1, which `fetch` cannot tell.
 */
export async function sendFiles(
  serviceId: string,
  files: Picked[],
  onPart: (part: number) => void,
): Promise<string> {
  const path = `/api/v1/services/${encodeURIComponent(serviceId)}/upload`
  // Asked first: an answer that comes while the files are still on their way can get lost.
  await post(`${path}?plan=true`)
  const { id } = await post(path, await pack(files), onPart)
  if (!id) throw broken()
  return id
}

const broken = () => new ApiError('unreachable', 'The upload broke off. Please try it again.')
const refused = () =>
  new ApiError(
    'unreachable',
    'The server did not take the files. Its disk may be full, or other uploads are running.',
  )

function post(path: string, body?: Blob, onPart?: (part: number) => void) {
  return new Promise<{ id?: string }>((done, failed) => {
    const request = new XMLHttpRequest()
    request.open('POST', path)
    request.setRequestHeader('Content-Type', 'application/gzip')
    request.responseType = 'json'
    if (onPart) {
      request.upload.addEventListener('progress', ({ loaded, total }) => onPart(loaded / total))
    }
    request.addEventListener('error', () => failed(broken()))
    request.addEventListener('abort', () => failed(broken()))
    request.addEventListener('load', () => {
      const answer = request.response ?? {}
      const { error } = answer
      if (request.status < 300) done(answer)
      else if (error?.message) failed(new ApiError(error.code, error.message, error.field))
      else failed(request.status >= 502 ? refused() : broken())
    })
    request.send(body)
  })
}
