/** Chrome and Safari still use the old names of these. Nobody who types "Kolkata" would find it. */
const RENAMED: Record<string, string> = {
  'America/Buenos_Aires': 'America/Argentina/Buenos_Aires',
  'America/Godthab': 'America/Nuuk',
  'Asia/Calcutta': 'Asia/Kolkata',
  'Asia/Katmandu': 'Asia/Kathmandu',
  'Asia/Rangoon': 'Asia/Yangon',
  'Asia/Saigon': 'Asia/Ho_Chi_Minh',
  'Europe/Kiev': 'Europe/Kyiv',
}

export const zoneName = (name: string) => RENAMED[name] ?? name

/** All time zones, to choose from. */
export const zoneNames = () => [
  ...new Set(['UTC', ...Intl.supportedValuesOf('timeZone').map(zoneName).toSorted()]),
]

/** The one of the person's computer. */
export const ownZone = () => zoneName(new Intl.DateTimeFormat().resolvedOptions().timeZone)
