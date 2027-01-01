import type { Engine } from './data'

/** What PostgreSQL can have besides itself. The value is the image for a version. */
const images = {
  pgvector: (version: string) => `pgvector/pgvector:pg${version}`,
  // Made from the same system as the official images of these versions, so a database can change from
  // one to the other. Images with an older PostGIS are not: text could then be in another order.
  postgis: (version: string) =>
    `postgis/postgis:${version}-${Number(version) >= 19 ? '3.7' : '3.6'}`,
}

export type Extra = keyof typeof images

/** There are images for these versions, but not for a tag such as `17-alpine`. */
const has = (version: string) => /^1[5-9]$/.test(version)

/** The image for this version, if there is one. */
export const imageWith = (extra: Extra, version: string) =>
  has(version) ? images[extra](version) : undefined

export const extrasOf = (engine: Engine | undefined, version: string | undefined) =>
  engine?.id === 'postgres' && version !== undefined && has(version)

/** What an image adds, if it is one of those that Podnest offers for this version. */
export const extraIn = (image: string | undefined, version: string) =>
  (Object.keys(images) as Extra[]).find(
    (extra) => image !== undefined && image === imageWith(extra, version),
  )

/** The image for another version, where Podnest knows it. */
export function imageFor(image: string, from: string, to: string) {
  const extra = extraIn(image, from)
  return extra && imageWith(extra, to)
}
