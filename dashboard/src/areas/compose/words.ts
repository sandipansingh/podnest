import type { ComposeService, PartState } from '../../api/schema'
import type { Look } from '../deploys/words'

const STATES: Record<PartState, { word: string; look: Look }> = {
  running: { word: 'Running', look: 'live' },
  starting: { word: 'Starting', look: 'building' },
  unhealthy: { word: 'Running, but its health check fails', look: 'failed' },
  restarting: { word: 'Crashed, starting again', look: 'failed' },
  finished: { word: 'Finished', look: 'asleep' },
  failed: { word: 'Ended with an error', look: 'failed' },
  stopped: { word: 'Not running', look: 'asleep' },
  unknown: { word: 'State not known', look: 'asleep' },
}

/** What one service does now, for people. */
export function partOf({ state, exit_code, restarts }: ComposeService) {
  const { word, look } = STATES[state]
  const times = `${restarts} ${restarts === 1 ? 'time' : 'times'}`
  if (state === 'failed' && exit_code != null) {
    return { word: `Ended with exit code ${exit_code}`, look }
  }
  if (state === 'restarting' && restarts > 0) {
    return { word: `Crashed ${times}, starting again`, look }
  }
  if (state === 'running' && restarts > 0) {
    return { word: `Running, crashed ${times} before`, look }
  }
  return { word, look }
}
