import { useQuery } from '@tanstack/react-query'
import { client } from '../../api/client'
import type { Tag } from '../../api/schema'
import { readAll } from '../projects/data'

const limit = 100

/** The tags of all teams of this person. */
export const useTags = () =>
  useQuery({
    queryKey: ['get', '/tags', 'all'],
    queryFn: () =>
      readAll(async (after) => {
        const { data } = await client.GET('/tags', { params: { query: { limit, after } } })
        return data!
      }),
  })

/** The color only helps the eye. The name always stands next to it. */
export function Name({ tag }: { tag: Tag }) {
  return (
    <span className="flex min-w-0 items-center gap-2">
      <span
        aria-hidden="true"
        className="size-2.5 shrink-0 rounded-full"
        style={{ backgroundColor: tag.color }}
      />
      <span className="min-w-0 break-words">{tag.name}</span>
    </span>
  )
}
