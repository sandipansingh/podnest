import type { CommandRun } from '../../api/schema'
import { took } from '../crons/cron'
import type { Look } from '../../ui/Status'

export type { CommandRun } from '../../api/schema'

export const STATES = {
  waiting: { word: 'Waiting', look: 'asleep' },
  running: { word: 'Running', look: 'building' },
  stopping: { word: 'Stopping', look: 'building' },
  done: { word: 'Done', look: 'live' },
  failed: { word: 'Failed', look: 'failed' },
  stopped: { word: 'Stopped', look: 'asleep' },
} satisfies Record<CommandRun['state'], { word: string; look: Look }>

/** It is not over yet. */
export const isOpen = ({ state }: CommandRun) =>
  state === 'waiting' || state === 'running' || state === 'stopping'

/** A stop was not asked for yet, and still helps. */
export const mayStop = ({ state }: CommandRun) => state === 'waiting' || state === 'running'

/** The grey line of a run, after its time. */
export const factsOf = (run: CommandRun) =>
  [run.version != null && `Deploy ${run.version}`, took(run)].filter(Boolean).join(' · ')

/** What stands where the output comes. */
export function silence(run: CommandRun): string {
  if (run.state === 'waiting') return 'It waits for its turn.'
  return isOpen(run) ? 'It has written nothing yet.' : 'It wrote nothing.'
}
