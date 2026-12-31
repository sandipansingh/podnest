import type { NamedPort } from '../../api/schema'

/** Reads `5432, 51820/udp`. Without a word after it, a port is TCP. `null` if it makes no sense. */
export function readPorts(text: string): NamedPort[] | null {
  const ports: NamedPort[] = []
  for (const word of text.split(/[\s,]+/).filter(Boolean)) {
    const found = /^(\d{1,5})(?:\/(tcp|udp))?$/i.exec(word)
    const port = Number(found?.[1])
    if (!found || port < 1 || port > 65535) return null
    ports.push({ port, protocol: found[2]?.toLowerCase() === 'udp' ? 'udp' : 'tcp' })
  }
  return ports
}

export const writePorts = (ports: NamedPort[]) =>
  ports.map(({ port, protocol }) => `${port}/${protocol}`).join(', ')
