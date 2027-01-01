import type { ComposeService, Deploy, PartState, Service } from '../../api/schema'
import { isRunning, type Look } from '../deploys/words'
import { troubleOf } from '../projects/words'
import { settingsOf } from './form'

const STATES: Record<PartState, { word: string; look: Look }> = {
  running: { word: 'Running', look: 'live' },
  starting: { word: 'Starting', look: 'building' },
  unhealthy: { word: 'Running, but its health check fails', look: 'failed' },
  restarting: { word: 'Crashed', look: 'failed' },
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
    return { word: `Crashed ${times}`, look }
  }
  if (state === 'running' && restarts > 0) {
    return { word: `Running, crashed ${times} before`, look }
  }
  return { word, look }
}

/** The whole project in one word. What needs a look comes first. */
export function stateOf(
  service: Service,
  newest: Deploy | undefined,
  parts: ComposeService[],
): { word: string; look: Look } {
  const { stopped } = settingsOf(service)
  const trouble = troubleOf(Boolean(service.live_deploy_id) && !stopped, service)
  if (service.server_lost && trouble) return trouble
  if (newest && isRunning(newest)) return { word: 'Deploying', look: 'building' }
  if (!service.live_deploy_id) {
    return newest?.state === 'failed'
      ? { word: 'Failed', look: 'failed' }
      : { word: 'Not live', look: 'asleep' }
  }
  if (stopped) return { word: 'Stopped', look: 'asleep' }
  const looks = parts.map((part) => partOf(part).look)
  const failed = looks.filter((look) => look === 'failed').length
  if (failed > 0) return { word: `${failed} of ${parts.length} failed`, look: 'failed' }
  if (looks.includes('building')) return { word: 'Starting', look: 'building' }
  return trouble ?? { word: 'Live', look: 'live' }
}
