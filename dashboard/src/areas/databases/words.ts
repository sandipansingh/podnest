import { type Database, nameOf, type Place } from './data'

/** What the server takes when nothing is chosen. */
const DEFAULT_MB = 1024

export function memoryText(mb = DEFAULT_MB) {
  const gb = mb / 1024
  return gb >= 1 && Number.isInteger(gb * 10) ? `${gb} GB` : `${mb} MB`
}

export function processorText(milli: number | undefined) {
  if (milli === undefined) return 'No limit'
  return milli === 1000 ? '1 core' : `${milli / 1000} cores`
}

export const kindOf = ({ database }: Database) => `${database.engine_name} ${database.version}`

/** Finds by what a row of the list shows. */
export function find(all: Database[], places: Place[], text: string) {
  const wanted = text.trim().toLowerCase()
  return all.filter((one) => {
    const place = places.find(({ environment }) => environment.id === one.environment_id)
    return [one.name, kindOf(one), place ? nameOf(place) : ''].some((part) =>
      part.toLowerCase().includes(wanted),
    )
  })
}
