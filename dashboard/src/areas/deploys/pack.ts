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
export const SKIPPED = ['.git', '.podnest', 'node_modules', '.DS_Store']
const RULES = ['.gitignore', '.podnestignore']

const isSecret = (name: string) => name === '.env' || /^\.env\..*local$/.test(name)

const folderOf = (path: string) => path.slice(0, path.lastIndexOf('/') + 1)

/** Leaves out what `podnest up` leaves out. `secrets` are files that a person may miss. */
export async function choose(all: Picked[]): Promise<{ files: Picked[]; secrets: string[] }> {
  const useful = all.filter(({ path }) => !path.split('/').some((part) => SKIPPED.includes(part)))
  const rules = new Map<string, Ignore>()
  // The second one is read last, so it wins.
  for (const name of RULES) {
    for (const { path, file } of useful) {
      if (path !== folderOf(path) + name) continue
      const folder = folderOf(path)
      if (!rules.has(folder)) rules.set(folder, ignore())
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
  const secret = ({ path }: Picked) => isSecret(path.slice(folderOf(path).length))
  return {
    files: kept.filter((one) => !secret(one)).toSorted((a, b) => (a.path < b.path ? -1 : 1)),
    secrets: useful.filter(secret).map(({ path }) => path),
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
