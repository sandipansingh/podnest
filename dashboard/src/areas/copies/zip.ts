// The browser can compress, but not write a zip file. These files are small texts, so they are put
// in as they are. The format: https://pkware.cachefly.net/webdocs/casestudies/APPNOTE.TXT

const VERSION = 20
/** Says that names are UTF-8. */
const UTF8 = 0x0800

/** One zip file with these texts by their path. */
export function zip(files: Record<string, string>, now = new Date()): Uint8Array<ArrayBuffer> {
  const encoder = new TextEncoder()
  const time = (now.getHours() << 11) | (now.getMinutes() << 5) | (now.getSeconds() >> 1)
  const day = ((now.getFullYear() - 1980) << 9) | ((now.getMonth() + 1) << 5) | now.getDate()
  const parts: Uint8Array[] = []
  const list: Uint8Array[] = []
  let at = 0
  for (const [path, text] of Object.entries(files)) {
    const name = encoder.encode(path)
    const data = encoder.encode(text)
    const about = numbers(
      [VERSION, 2],
      [UTF8, 2],
      [0, 2], // not compressed
      [time, 2],
      [day, 2],
      [checksum(data), 4],
      [data.length, 4],
      [data.length, 4],
      [name.length, 2],
      [0, 2],
    )
    const entry = [numbers([0x04034b50, 4]), about, name, data]
    const place = numbers([0, 2], [0, 2], [0, 2], [0, 4], [at, 4])
    list.push(numbers([0x02014b50, 4], [VERSION, 2]), about, place, name)
    parts.push(...entry)
    at += length(entry)
  }
  const count = Object.keys(files).length
  const end = numbers(
    [0x06054b50, 4],
    [0, 4],
    [count, 2],
    [count, 2],
    [length(list), 4],
    [at, 4],
    [0, 2],
  )
  return joined([...parts, ...list, end])
}

const length = (parts: Uint8Array[]) => parts.reduce((sum, part) => sum + part.length, 0)

function joined(parts: Uint8Array[]) {
  const all = new Uint8Array(length(parts))
  let at = 0
  for (const part of parts) {
    all.set(part, at)
    at += part.length
  }
  return all
}

/** Each value in this many bytes, the smallest byte first. */
function numbers(...values: [value: number, bytes: 2 | 4][]) {
  const all = values.flatMap(([value, bytes]) =>
    Array.from({ length: bytes }, (_, index) => (value >>> (8 * index)) & 0xff),
  )
  return Uint8Array.from(all)
}

/** CRC-32, as every zip file has it. */
function checksum(data: Uint8Array) {
  let crc = 0xffffffff
  for (const byte of data) {
    crc ^= byte
    for (let bit = 0; bit < 8; bit++) crc = (crc >>> 1) ^ (crc & 1 ? 0xedb88320 : 0)
  }
  return (crc ^ 0xffffffff) >>> 0
}
