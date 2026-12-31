import type { GpusOfServer } from '../../api/schema'
import type { Look } from '../../ui/Status'

export function stateOf({ looked_at, problem, cards }: GpusOfServer): { word: string; look: Look } {
  if (!looked_at) return { word: 'Not looked yet', look: 'asleep' }
  if (cards.length === 0) return { word: 'No card found', look: 'asleep' }
  return problem ? { word: 'Not ready', look: 'building' } : { word: 'Ready', look: 'live' }
}
