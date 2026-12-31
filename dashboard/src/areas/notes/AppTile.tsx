import type { ComponentProps } from 'react'
import { api } from '../../api/client'
import { Tile } from '../../ui/Tile'

/** All of them at once, because lists show many apps. */
export const useIcons = () => api.useQuery('get', '/icons', {}, { staleTime: 60_000 })

/** The square in front of the name of a service, with its own icon if it has one. */
export function AppTile({ id, ...props }: ComponentProps<typeof Tile> & { id?: string }) {
  const address = useIcons().data?.items.find((one) => one.service_id === id)?.address
  return <Tile {...props} {...(address && { picture: address })} />
}
