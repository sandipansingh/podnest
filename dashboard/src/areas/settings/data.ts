import { useQueryClient } from '@tanstack/react-query'
import { api } from '../../api/client'
import { offerUndo } from '../../ui/changes'

/** Saves settings of the install. `null` puts one back to its default. */
export function useChangeSettings(done: string) {
  const queries = useQueryClient()
  const save = api.useMutation('patch', '/settings', {
    onSuccess: async (answer) => {
      offerUndo(done, answer)
      // Settings show on many screens, such as the own name and logo.
      await queries.invalidateQueries()
    },
  })
  const { error, isPending } = save
  const change = (values: Record<string, unknown>) => save.mutate({ body: { values } })
  return { change, error, isPending }
}
