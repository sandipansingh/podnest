import type { Look } from '../../ui/Status'

type State = { look: Look; word: string }

/** `About an hour` starts with a capital in Docker's text, which stands inside a sentence here. */
const lower = (time: string) => time[0]!.toLowerCase() + time.slice(1)

/** What Docker says about a container, in plain words. Text that is not known stays as it is. */
export function stateOf({ status, running }: { status: string; running: boolean }): State {
  const [, time, note] = /^Up ([^()]+?)(?: \((.+)\))?$/.exec(status) ?? []
  if (time) {
    if (!note || note === 'healthy') return { look: 'live', word: `Running for ${lower(time)}` }
    if (note === 'unhealthy') return { look: 'failed', word: 'Does not answer its check' }
    if (note === 'health: starting') return { look: 'building', word: 'Starting' }
    if (note === 'Paused') return { look: 'asleep', word: 'Paused' }
  }
  if (status.startsWith('Restarting (')) return { look: 'failed', word: 'Keeps restarting' }
  const [, code, ago] = /^Exited \((\d+)\) (.+ ago)$/.exec(status) ?? []
  if (code && ago) {
    // Docker ends a container that somebody stopped with 137 or 143, so those are no failures.
    return ['0', '137', '143'].includes(code)
      ? { look: 'asleep', word: `Stopped ${lower(ago)}` }
      : { look: 'failed', word: `Failed ${lower(ago)}` }
  }
  return { look: running ? 'live' : 'asleep', word: status }
}
