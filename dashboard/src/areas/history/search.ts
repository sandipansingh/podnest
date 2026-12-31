export type Search = {
  q?: string
  actor_type?: string
  team_id?: string
  from?: number
  to?: number
}

export function readSearch(form: FormData): Search {
  const text = (name: string) => String(form.get(name) ?? '').trim()
  const search: Search = {}
  for (const name of ['q', 'actor_type', 'team_id'] as const) {
    if (text(name)) search[name] = text(name)
  }
  // Without a time zone in the text, this is midnight where the person is.
  if (text('from')) search.from = new Date(`${text('from')}T00:00`).getTime()
  if (text('to')) search.to = new Date(`${text('to')}T23:59:59.999`).getTime()
  return search
}

export function exportAddress(format: 'csv' | 'json', search: Search): string {
  const query = new URLSearchParams({ format })
  for (const [name, value] of Object.entries(search)) query.set(name, String(value))
  return `/api/v1/audit-events/export?${query}`
}
