import { inWords } from '../teams/permissions'

export type Choice = { action: string; label: string; hint?: string }

/**
 * What the page offers for `mcp.allowed_actions`. The server has the last word on what can be
 * allowed. An action that is missing here stays safe: it waits for a person.
 */
const OFFERED: Choice[] = [
  {
    action: 'databases.restart',
    label: 'Restart databases',
    hint: 'Apps lose the database for a moment.',
  },
  {
    action: 'databases.stop',
    label: 'Stop databases',
    hint: 'Apps that use one stop working until it is started again.',
  },
  { action: 'databases.delete', label: 'Delete databases', hint: 'With all their data.' },
  { action: 'services.delete', label: 'Delete apps' },
  {
    action: 'environments.delete',
    label: 'Delete environments',
    hint: 'With all apps and databases in them.',
  },
  {
    action: 'projects.delete',
    label: 'Delete projects',
    hint: 'With all apps and databases in them.',
  },
]

/** The boxes to show. What is saved but not known here gets one too, so it can be taken away. */
export function choices(saved: string[]): Choice[] {
  const unknown = saved.filter((action) => !OFFERED.some((choice) => choice.action === action))
  return [...OFFERED, ...unknown.map((action) => ({ action, label: inWords(action) }))]
}

/** The value of the setting. Anything that is not a list of names allows nothing. */
export const allowedIn = (value: unknown): string[] =>
  Array.isArray(value) ? value.filter((name) => typeof name === 'string') : []

/** The settings that most AI apps take, with a place for the key. */
export const forApp = (url: string) =>
  JSON.stringify(
    {
      mcpServers: {
        podnest: {
          command: 'podnest',
          args: ['mcp', url],
          env: { PODNEST_API_KEY: 'your key for an AI' },
        },
      },
    },
    null,
    2,
  )

/** `podnest mcp` sends the key only over https, except to its own computer. */
export function canConnect(url: string): boolean {
  const { protocol, hostname } = new URL(url)
  return protocol === 'https:' || ['localhost', '127.0.0.1', '[::1]'].includes(hostname)
}
