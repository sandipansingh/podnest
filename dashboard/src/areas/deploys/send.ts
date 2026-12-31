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
  const packed = await pack(files)
  return new Promise((done, failed) => {
    const lost = () =>
      failed(new ApiError('unreachable', 'The upload broke off. Please try it again.'))
    const request = new XMLHttpRequest()
    request.open('POST', `/api/v1/services/${encodeURIComponent(serviceId)}/upload`)
    request.setRequestHeader('Content-Type', 'application/gzip')
    request.responseType = 'json'
    request.upload.addEventListener('progress', ({ loaded, total }) => onPart(loaded / total))
    request.addEventListener('error', lost)
    request.addEventListener('abort', lost)
    request.addEventListener('load', () => {
      const { id, error } = request.response ?? {}
      if (request.status < 300 && id) done(id)
      else if (error?.message) failed(new ApiError(error.code, error.message, error.field))
      else lost()
    })
    request.send(packed)
  })
}
