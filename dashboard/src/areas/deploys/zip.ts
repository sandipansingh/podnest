import { isSkipped, type Picked } from './pack'

const damaged = () => new Error('This zip is damaged, or of a kind that Podnest cannot read.')

/** The most that a list of files at the end of a zip can have behind it. */
const LONGEST_END = 22 + 65_535

/** What the server accepts, once it is unpacked. */
const LARGEST = 1024 * 1024 * 1024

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
  let [at, total] = [0, 0]
  for (let index = 0; index < count; index++) {
    if (at + 46 > list.byteLength || list.getUint32(at, true) !== 0x02014b50) throw damaged()
    const [flags, method] = [list.getUint16(at + 8, true), list.getUint16(at + 10, true)]
    const sum = list.getUint32(at + 16, true)
    const packedSize = list.getUint32(at + 20, true)
    const size = list.getUint32(at + 24, true)
    const isLink = (list.getUint16(at + 40, true) & 0xf000) === 0xa000
    const nameSize = list.getUint16(at + 28, true)
    const place = list.getUint32(at + 42, true)
    if (at + 46 + nameSize > list.byteLength) throw damaged()
    const name = new TextDecoder()
      .decode(new Uint8Array(list.buffer, at + 46, nameSize))
      .replaceAll('\\', '/')
    const path = name.replace(/^(\.\/)+/, '')
    at += 46 + nameSize + list.getUint16(at + 30, true) + list.getUint16(at + 32, true)
    if (path.endsWith('/') || path.startsWith('__MACOSX/') || isSkipped(path)) continue
    if (path.startsWith('/') || path.split('/').some((part) => part === '..' || part === '.')) {
      throw new Error(`"${name}" in this zip leads out of its folder.`)
    }
    if (isLink) {
      throw new Error(`"${name}" in this zip is a link. Unpack the zip, and choose the folder.`)
    }
    total += size
    if (total > LARGEST) {
      throw new Error('This zip is too big. Unpacked, it may have up to 1 GB.')
    }
    if (flags & 1) throw new Error('This zip has a password. Unpack it first.')
    if (method !== 0 && method !== 8) throw damaged()

    const before = new DataView(await zip.slice(place, place + 30).arrayBuffer())
    if (before.byteLength < 30 || before.getUint32(0, true) !== 0x04034b50) throw damaged()
    const begin = place + 30 + before.getUint16(26, true) + before.getUint16(28, true)
    const packed = zip.slice(begin, begin + packedSize)
    files.push({ path, file: new File([await read(packed, method === 8, size, sum)], path) })
  }
  return files
}

/** Reads one file, and stops as soon as it is not what the list says. */
async function read(packed: Blob, isPacked: boolean, size: number, sum: number): Promise<Blob> {
  const plain = packed.stream()
  const stream = isPacked ? plain.pipeThrough(new DecompressionStream('deflate-raw')) : plain
  const parts: BlobPart[] = []
  let [found, crc] = [0, 0xffffffff]
  const reader = stream.getReader()
  for (;;) {
    const { done, value } = await reader.read().catch(() => {
      throw damaged()
    })
    if (done) break
    found += value.length
    if (found > size) {
      void reader.cancel().catch(() => undefined)
      throw damaged()
    }
    for (const byte of value) crc = CRC[(crc ^ byte) & 0xff]! ^ (crc >>> 8)
    parts.push(value)
  }
  if (found !== size || (crc ^ 0xffffffff) >>> 0 !== sum) throw damaged()
  return new Blob(parts)
}

/** For the checksum of a zip, CRC-32. */
const CRC = Uint32Array.from({ length: 256 }, (_, byte) => {
  let value = byte
  for (let bit = 0; bit < 8; bit++) value = value & 1 ? 0xedb88320 ^ (value >>> 1) : value >>> 1
  return value
})
