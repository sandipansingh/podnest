import type { RehearsalResult } from '../../api/schema'
import { agoText } from '../backups/words'

/** The newest try in one or two sentences. */
export function lastTry(last: RehearsalResult, now: number): string {
  const { deploy_number: number, database, took_ms: took } = last
  if (last.state === 'waiting') return `Deploy ${number} is trying the command on a copy now.`
  const from =
    last.backup_at == null ? '' : ` The copy is from a backup made ${agoText(last.backup_at, now)}.`
  if (last.state === 'passed') {
    const time = took == null ? '' : ` It took ${Math.max(1, Math.round(took / 1000))} s.`
    return `Deploy ${number}: the command worked on a copy of ${database}.${time}${from}`
  }
  if (last.state === 'failed') {
    return `Deploy ${number}: the command failed on a copy of ${database}. The real database was not touched.`
  }
  return `Deploy ${number}: the command could not be tried on a copy, so the deploy stopped. The real database was not touched.`
}
