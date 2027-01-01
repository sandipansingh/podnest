import { useEffect, useRef, useState } from 'react'
import { ApiError } from '../../api/client'
import { problemOf } from '../backups/file'
import { clean } from '../logs/clean'
import { contentUrl, inside } from './place'

/** The server takes no larger file. */
export const LARGEST_UPLOAD = 1024 ** 3

type Place = { serviceId: string; volumeId: string; folder: string }

/** What is on its way: the file, its number, how many there are, and how much of it is sent. */
export type Sending = { name: string; at: number; of: number; percent: number }

/** Sends files one after the other. After one that fails, the rest stays here. */
export function useUploads({ serviceId, volumeId, folder }: Place, done: () => void) {
  const [sending, setSending] = useState<Sending>()
  const [error, setError] = useState<unknown>()
  const stop = useRef<AbortController>(undefined)
  useEffect(() => () => stop.current?.abort(), [])

  async function send(files: File[]) {
    setError(undefined)
    const large = files.find(({ size }) => size > LARGEST_UPLOAD)
    if (large) {
      setError(
        new ApiError('invalid', `${clean(large.name)} is larger than 1 GB, which is too much.`),
      )
      return
    }
    const control = new AbortController()
    stop.current = control
    for (const [index, file] of files.entries()) {
      const now = { name: file.name, at: index + 1, of: files.length }
      setSending({ ...now, percent: 0 })
      const url = contentUrl(serviceId, volumeId, inside(folder, file.name))
      try {
        await sendFile(url, file, control.signal, (percent) => setSending({ ...now, percent }))
      } catch (failure) {
        if (!control.signal.aborted) setError(named(failure, file, files.length))
        break
      }
    }
    setSending(undefined)
    // Also after a failure, because some may be there.
    done()
  }

  return {
    sending,
    error,
    send,
    stop: () => stop.current?.abort(),
    reset: () => setError(undefined),
  }
}

/** With several files, people need to know which one it was. */
function named(error: unknown, file: File, count: number) {
  if (count === 1 || !(error instanceof ApiError)) return error
  return new ApiError(error.code, `${clean(file.name)}: ${error.message}`)
}

/** `fetch` cannot say how far it is, and a large file takes long. */
function sendFile(url: string, file: File, signal: AbortSignal, progress: (part: number) => void) {
  return new Promise<void>((resolve, reject) => {
    const request = new XMLHttpRequest()
    request.open('PUT', url)
    request.setRequestHeader('Content-Type', 'application/octet-stream')
    request.upload.onprogress = ({ loaded, total }) =>
      progress(total > 0 ? Math.floor((loaded / total) * 100) : 0)
    request.onload = () => {
      if (request.status >= 200 && request.status < 300) resolve()
      else reject(problemOf(request.responseText))
    }
    request.onerror = () => reject(problemOf(''))
    request.onabort = () => reject(new ApiError('stopped', 'The upload was stopped.'))
    signal.addEventListener('abort', () => request.abort())
    request.send(file)
  })
}
