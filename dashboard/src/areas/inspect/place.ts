import type { Files } from '../../api/schema'

export type Entry = Files['items'][number]

/** The address of a file from the top of its volume. */
export const inside = (folder: string, name: string) => (folder ? `${folder}/${name}` : name)

/** The folders above and including this one, from the top. */
export function steps(folder: string): { name: string; path: string }[] {
  if (!folder) return []
  const names = folder.split('/')
  return names.map((name, at) => ({ name, path: names.slice(0, at + 1).join('/') }))
}

export function contentUrl(service: string, volume_id: string, path: string) {
  const query = new URLSearchParams({ volume_id, path })
  return `/api/v1/services/${encodeURIComponent(service)}/files/content?${query}`
}

export function size(bytes: number): string {
  const units = ['B', 'KB', 'MB', 'GB', 'TB']
  let unit = 0
  while (bytes >= 1024 && unit < units.length - 1) {
    bytes /= 1024
    unit += 1
  }
  return `${unit && bytes < 10 ? bytes.toFixed(1) : Math.round(bytes)} ${units[unit]}`
}
