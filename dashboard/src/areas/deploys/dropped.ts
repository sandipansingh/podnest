import { isSkipped, type Picked } from './pack'

/** What a file field gives, for files and for a whole folder. */
export const ofField = (files: FileList): Picked[] =>
  [...files].map((file) => ({ path: file.webkitRelativePath || file.name, file }))

/** What was dropped. Call it at once: the browser forgets the list when the event is over. */
export function ofDrop(dropped: DataTransfer): Promise<Picked[]> {
  const items = [...dropped.items].filter(({ kind }) => kind === 'file')
  const entries = items.flatMap((item) => item.webkitGetAsEntry() ?? [])
  // Some programs hand over files that have no place on the disk. Chrome has no entry for them, and
  // Safari has one that cannot be read.
  const files = ofField(dropped.files)
  if (entries.length < items.length) return Promise.resolve(files)
  return walk(entries).catch((error: unknown) => {
    if (entries.some((entry) => entry.isDirectory)) throw error
    return files
  })
}

async function walk(entries: FileSystemEntry[], found: Picked[] = []): Promise<Picked[]> {
  for (const entry of entries) {
    // Not even looked into, because node_modules can hold a hundred thousand files.
    if (isSkipped(entry.name)) continue
    if (entry.isDirectory) {
      await walk(await inside(entry as FileSystemDirectoryEntry), found)
    } else {
      const file = await new Promise<File>((done, failed) =>
        (entry as FileSystemFileEntry).file(done, failed),
      )
      found.push({ path: entry.fullPath.replace(/^\//, ''), file })
    }
  }
  return found
}

async function inside(folder: FileSystemDirectoryEntry): Promise<FileSystemEntry[]> {
  const reader = folder.createReader()
  const all: FileSystemEntry[] = []
  for (;;) {
    // It gives a hundred at a time, and none at the end.
    const some = await new Promise<FileSystemEntry[]>((done, failed) =>
      reader.readEntries(done, failed),
    )
    if (some.length === 0) return all
    all.push(...some)
  }
}
