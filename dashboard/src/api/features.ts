import { api } from './client'
import type { Feature } from './schema'

/**
 * What this version of Podnest leaves out: `const { has, planned } = useFeatures()`. Both are false
 * until the server has said it, so that nothing is offered and taken away again.
 *
 * Only hide what starts something new. What already runs must stay visible, with every way out.
 */
export function useFeatures() {
  const left = api.useQuery('get', '/system/features', {}, { staleTime: Infinity }).data?.planned
  return {
    has: (feature: Feature) => left !== undefined && !left.includes(feature),
    planned: (feature: Feature) => left !== undefined && left.includes(feature),
  }
}

/** The end of a sentence that starts with the feature. */
export const PLANNED = 'is planned. It is not ready in this version of Podnest.'
