import type { Picked } from './pack'

const damaged = () => new Error('This zip is damaged, or of a kind that Podnest cannot read.')

/** The most that a list of files at the end of a zip can have behind it. */
const LONGEST_END = 22 + 65_535

/** Reads the files of a zip in the browser, so that the server needs only one way to get files. */
export async function unzip(zip: File): Promise<Picked[]> {
  const from = Math.max(0, zip.size - LONGEST_END)
  const tail = new DataView(await zip.slice(from).arrayBuffer())
  let end = tail.byteLength - 22
  while (end >= 0 && tail.getUint32(end, true) !== 0x06054b50) end--
  if (end < 0) throw damaged()
  const count = tail.getUint16(end + 10, true)
  const start = tail.getUint32(end + 16, true)
  // Zips over 4 GB or 65,535 files keep these numbers elsewhere.
  if (count === 0xffff || start === 0xffffffff) throw damaged()
  const list = new DataView(
    await zip.slice(start, start + tail.getUint32(end + 12, true)).arrayBuffer(),
  )
  const files: Picked[] = []
  let at = 0
  for (let index = 0; index < count; index++) {
    if (at + 46 > list.byteLength || list.getUint32(at, true) !== 0x02014b50) throw damaged()
    const [flags, method] = [list.getUint16(at + 8, true), list.getUint16(at + 10, true)]
    const packedSize = list.getUint32(at + 20, true)
    const nameSize = list.getUint16(at + 28, true)
    const place = list.getUint32(at + 42, true)
    if (at + 46 + nameSize > list.byteLength) throw damaged()
    const path = new TextDecoder()
      .decode(new Uint8Array(list.buffer, at + 46, nameSize))
      .replaceAll('\\', '/')
    at += 46 + nameSize + list.getUint16(at + 30, true) + list.getUint16(at + 32, true)
    if (path.endsWith('/') || path.startsWith('__MACOSX/')) continue
    if (flags & 1) throw new Error('This zip has a password. Unpack it first.')
    if (method !== 0 && method !== 8) throw damaged()

    const before = new DataView(await zip.slice(place, place + 30).arrayBuffer())
    if (before.byteLength < 30 || before.getUint32(0, true) !== 0x04034b50) throw damaged()
    const begin = place + 30 + before.getUint16(26, true) + before.getUint16(28, true)
    const packed = zip.slice(begin, begin + packedSize)
    files.push({ path, file: new File([method === 8 ? await inflate(packed) : packed], path) })
  }
  return files
}

async function inflate(packed: Blob): Promise<Blob> {
  const stream = packed.stream().pipeThrough(new DecompressionStream('deflate-raw'))
  return new Response(stream).blob().catch(() => {
    throw damaged()
  })
}
