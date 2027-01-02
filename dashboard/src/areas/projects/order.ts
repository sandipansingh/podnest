import type { Project, Service } from '../../api/schema'

export const ORDERS = {
  oldest: 'Oldest first',
  newest: 'Newest first',
  name: 'By name',
  deployed: 'Last deployed first',
} as const

export type Order = keyof typeof ORDERS

/** How this browser shows the projects. `pins` are IDs. */
export type View = { order: Order; pins: string[] }

const KEY = 'projects.view'

/** Anything odd, such as from another version, counts as never chosen. */
export function readView(kept: string | null): View {
  let found: Partial<View> | null = null
  try {
    found = JSON.parse(kept ?? 'null')
  } catch {
    // The usual order.
  }
  const { order, pins } = found ?? {}
  return {
    order: order && Object.hasOwn(ORDERS, order) ? order : 'oldest',
    pins: Array.isArray(pins) ? pins : [],
  }
}

export const keptView = () => readView(localStorage.getItem(KEY))
export const keepView = (view: View) => localStorage.setItem(KEY, JSON.stringify(view))

/** `projects` come oldest first. */
export function inOrder(
  projects: Project[],
  services: Service[] | undefined,
  { order, pins }: View,
): Project[] {
  const sorted = order === 'newest' ? projects.toReversed() : [...projects]
  if (order === 'name') {
    sorted.sort((a, b) => a.name.localeCompare(b.name, 'en', { numeric: true }))
  }
  if (order === 'deployed') {
    // The ID of a deploy begins with its time.
    const last = new Map<string, string>()
    for (const { project_id, live_deploy_id: id } of services ?? []) {
      if (id && id > (last.get(project_id) ?? '')) last.set(project_id, id)
    }
    const of = ({ id }: Project) => last.get(id) ?? ''
    sorted.sort((a, b) => (of(a) < of(b) ? 1 : of(a) > of(b) ? -1 : 0))
  }
  const isPinned = ({ id }: Project) => pins.includes(id)
  return [...sorted.filter(isPinned), ...sorted.filter((one) => !isPinned(one))]
}
