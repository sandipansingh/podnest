import type { ImageUpdates, WantedImageUpdates } from '../../api/schema'
import type { Look } from '../../ui/Status'

export type Mode = ImageUpdates['mode']

export type Said = { word: string; look: Look; text: string }

/** What the last look found. `of` is `app` or `service`. */
export function stateOf(updates: ImageUpdates, of: 'app' | 'service'): Said {
  if (updates.mode === 'off') {
    return { word: 'Not watched', look: 'asleep', text: 'Podnest does not look for new versions.' }
  }
  if (updates.problem) {
    return { word: 'Could not look', look: 'failed', text: updates.problem }
  }
  if (updates.state === 'newer') {
    if (updates.failed) {
      return {
        word: 'Update failed',
        look: 'failed',
        text: 'Podnest tried the newest version, and it did not stay live. It waits for the next one, or you can try again.',
      }
    }
    const text = updates.newest
      ? `Version ${updates.newest} is out.`
      : 'The registry has a newer one under the same name. An update is a normal deploy, so what you saved since the last one goes live too.'
    return { word: 'Newer version', look: 'building', text }
  }
  if (updates.state === 'newest') {
    return { word: 'Up to date', look: 'live', text: `This ${of} runs the newest version.` }
  }
  if (updates.state === 'nothing_newer') {
    return {
      word: 'Nothing newer',
      look: 'live',
      text: 'No newer version came out since Podnest looks. It cannot tell how old the running one was then. Deploy once to be sure.',
    }
  }
  return updates.looked_at
    ? { word: 'Not known', look: 'asleep', text: `Podnest can tell once the ${of} is deployed.` }
    : { word: 'Looking', look: 'building', text: 'Podnest asks within a minute.' }
}

export const HOURS = Array.from({ length: 24 }, (_, hour) => ({
  hour,
  label: `${String(hour).padStart(2, '0')}:00`,
}))

/** Chrome still uses the old names of these, and nobody looks for them there. */
const RENAMED: Record<string, string> = {
  'America/Godthab': 'America/Nuuk',
  'Asia/Calcutta': 'Asia/Kolkata',
  'Asia/Katmandu': 'Asia/Kathmandu',
  'Asia/Rangoon': 'Asia/Yangon',
  'Asia/Saigon': 'Asia/Ho_Chi_Minh',
  'Europe/Kiev': 'Europe/Kyiv',
}
const today = (zone: string) => RENAMED[zone] ?? zone

export const ownTimeZone = () => today(new Intl.DateTimeFormat().resolvedOptions().timeZone)

/** All that the browser knows, and the ones that are used. */
export function timeZones(...used: (string | null | undefined)[]): string[] {
  const all = new Set([...Intl.supportedValuesOf('timeZone').map(today), 'UTC'])
  for (const zone of used) if (zone) all.add(zone)
  return [...all].toSorted()
}

export const isSame = (updates: ImageUpdates, wanted: WantedImageUpdates) =>
  updates.mode === wanted.mode &&
  (wanted.mode !== 'auto' ||
    (updates.hour === wanted.hour && updates.time_zone === wanted.time_zone))
