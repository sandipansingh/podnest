import type { CiRunner, CiRunnerSetup } from '../../api/schema'
import type { Look } from '../../ui/Status'

export const START = {
  label: 'podnest',
  server_id: 'srv_local',
  at_once: 1,
  memory_mb: 2048,
  cpu_milli: 2000,
} satisfies Partial<CiRunnerSetup>

type Entered = { get: (name: string) => FormDataEntryValue | null }

/** What the form says. A field that is not shown keeps what was saved. */
export function setupOf(form: Entered, saved?: CiRunnerSetup): CiRunnerSetup {
  const before = { ...START, connection_id: '', repo: '', ...saved }
  const text = (name: string, or: string) => {
    const value = form.get(name)
    return typeof value === 'string' ? value.trim() : or
  }
  return {
    connection_id: text('connection_id', before.connection_id),
    repo: text('repo', before.repo),
    label: text('label', before.label),
    server_id: text('server_id', before.server_id),
    at_once: Number(text('at_once', String(before.at_once))),
    memory_mb: Number(text('memory_mb', String(before.memory_mb))),
    cpu_milli: Math.round(Number(text('cpu', String(before.cpu_milli / 1000))) * 1000),
  }
}

export function stateOf({ problem, running }: Pick<CiRunner, 'problem' | 'running'>): {
  look: Look
  word: string
} {
  if (problem) return { look: 'failed', word: 'Problem' }
  if (running > 0)
    return { look: 'building', word: running === 1 ? '1 job running' : `${running} jobs running` }
  return { look: 'live', word: 'Ready' }
}

/** Such as `2 GB, 1.5 CPUs`. */
export function limitsOf({ memory_mb = 2048, cpu_milli = 2000 }: Partial<CiRunnerSetup>) {
  const memory = memory_mb % 1024 === 0 ? `${memory_mb / 1024} GB` : `${memory_mb} MB`
  const cpu = cpu_milli / 1000
  return `${memory}, ${cpu} ${cpu === 1 ? 'CPU' : 'CPUs'}`
}
