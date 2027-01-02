import ignore, { type Ignore } from 'ignore'

/** A file from this computer, with its place in the folder. */
export type Picked = { path: string; file: File }

/** The same as `LARGEST_UPLOAD` on the server. */
const LARGEST = 500 * 1024 * 1024

/** Takes the chosen folder itself off all names, and tells what it is called. */
export function withoutTop(files: Picked[]): { name?: string; files: Picked[] } {
  const top = files[0]?.path.split('/')[0]
  if (!top || !files.every(({ path }) => path.startsWith(`${top}/`))) return { files }
  return {
    name: top,
    files: files.map(({ path, file }) => ({ path: path.slice(top.length + 1), file })),
  }
}

/** Never belongs on a server. The same as in `podnest up`. */
const SKIPPED = ['.git', '.podnest', 'node_modules', '.ds_store']
const RULES = ['.gitignore', '.podnestignore']

const isSecret = (name: string) => /^\.env(\..*local)?$/i.test(name)
/** Goes along, but may hold more than its owner thinks. */
const mayBeSecret = (name: string) => /^\.env\.(?!example|sample|template)/i.test(name)

/** Whether a file is in one of the places that never belong on a server, or is one. */
export const isSkipped = (path: string) =>
  path.split('/').some((part) => SKIPPED.includes(part.toLowerCase()))

/**
 * Whether the browser may have kept files back. Safari hands over a folder without the files whose
 * names begin with a dot, and says nothing about it. Without the `.gitignore`, nobody knows what
 * should stay here. In a zip they are all there.
 */
export const mayMissHidden = (all: Picked[], vendor = navigator.vendor) =>
  vendor.startsWith('Apple') &&
  all.some(({ path }) => path.includes('/')) &&
  !all.some(({ path }) => path.split('/').some((part) => part.startsWith('.')))

const folderOf = (path: string) => path.slice(0, path.lastIndexOf('/') + 1)

export type Chosen = {
  files: Picked[]
  /** Left out, and a person may miss them. */
  secrets: string[]
  /** Not left out, and a person may want to know. */
  noted: string[]
}

/** Leaves out what `podnest up` leaves out. */
export async function choose(all: Picked[]): Promise<Chosen> {
  const useful = all.filter(({ path }) => !isSkipped(path))
  const rules = new Map<string, Ignore>()
  // The second one is read last, so it wins.
  for (const name of RULES) {
    for (const { path, file } of useful) {
      if (path !== folderOf(path) + name) continue
      const folder = folderOf(path)
      if (!rules.has(folder)) rules.set(folder, ignore({ ignorecase: false }))
      rules.get(folder)!.add(await file.text())
    }
  }

  const known = new Map<string, boolean>([['', false]])
  /** Folders end with a slash. */
  const isIgnored = (path: string): boolean => {
    const before = known.get(path)
    if (before !== undefined) return before
    const above = folderOf(path.replace(/\/$/, ''))
    let answer = isIgnored(above)
    // What is in an ignored folder cannot come back. Otherwise the nearest rule wins.
    for (let folder = above; !answer; folder = folderOf(folder.slice(0, -1))) {
      const found = rules.get(folder)?.test(path.slice(folder.length))
      if (found?.ignored) answer = true
      if (found?.ignored || found?.unignored || folder === '') break
    }
    known.set(path, answer)
    return answer
  }

  const kept = useful.filter(({ path }) => !isIgnored(path))
  const nameOf = ({ path }: Picked) => path.slice(folderOf(path).length)
  const secret = (one: Picked) => isSecret(nameOf(one))
  const files = kept.filter((one) => !secret(one))
  return {
    files: files.toSorted((a, b) => (a.path < b.path ? -1 : 1)),
    secrets: useful.filter(secret).map(({ path }) => path),
    noted: files.filter((one) => mayBeSecret(nameOf(one))).map(({ path }) => path),
  }
}

const BLOCK = 512
const utf8 = new TextEncoder()

/** The block in front of each file in a tar. */
function header(
  name: Uint8Array,
  size: number,
  mode: number,
  kind: string,
): Uint8Array<ArrayBuffer> {
  const block = new Uint8Array(BLOCK)
  const write = (text: string, at: number) => block.set(utf8.encode(text), at)
  const octal = (value: number, length: number) => `${value.toString(8).padStart(length, '0')}\0`
  block.set(name.slice(0, 100))
  write(octal(mode, 7), 100)
  // The owner and the time say something about this computer, so they stay empty.
  write(octal(0, 7), 108)
  write(octal(0, 7), 116)
  write(octal(size, 11), 124)
  write(octal(0, 11), 136)
  write(' '.repeat(8), 148)
  write(kind, 156)
  write('ustar\x0000', 257)
  const sum = block.reduce((total, byte) => total + byte, 0)
  write(`${octal(sum, 6)} `, 148)
  return block
}

const padding = (size: number) => new Uint8Array((BLOCK - (size % BLOCK)) % BLOCK)

/** Browsers do not tell which files are programs, so their first letters have to. */
async function isProgram(file: File) {
  const start = new Uint8Array(await file.slice(0, 4).arrayBuffer())
  const text = String.fromCharCode(...start)
  return text.startsWith('#!') || text === '\x7fELF'
}

/** What the server unpacks: a gzipped tar. The files are read while it is made, not before. */
export async function pack(files: Picked[]): Promise<Blob> {
  const parts: BlobPart[] = []
  for (let at = 0; at < files.length; at += 64) {
    const some = files.slice(at, at + 64)
    const programs = await Promise.all(some.map(({ file }) => isProgram(file)))
    for (const [index, { path, file }] of some.entries()) {
      const name = utf8.encode(path)
      if (name.length > 100) {
        const whole = utf8.encode(`${path}\0`)
        const about = header(utf8.encode('././@LongLink'), whole.length, 0o644, 'L')
        parts.push(about, whole, padding(whole.length))
      }
      const mode = programs[index] ? 0o755 : 0o644
      parts.push(header(name, file.size, mode, '0'), file, padding(file.size))
    }
  }
  parts.push(new Uint8Array(2 * BLOCK))
  const zipped = new Blob(parts).stream().pipeThrough(new CompressionStream('gzip'))
  const packed = await new Response(zipped).blob()
  if (packed.size > LARGEST) throw new Error('These files are too big. They may have up to 500 MB.')
  return packed
}
