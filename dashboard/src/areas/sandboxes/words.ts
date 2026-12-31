import type { Sandbox, SandboxRun, SandboxSettings } from '../../api/schema'
import type { Look } from '../../ui/Status'

type Shown = { look: Look; word: string }

export const stateOf = ({ state }: Pick<Sandbox, 'state'>): Shown =>
  ({
    waiting: { look: 'building', word: 'Starting' },
    running: { look: 'live', word: 'Running' },
    ending: { look: 'building', word: 'Stopping' },
    ended: { look: 'asleep', word: 'Ended' },
  })[state] as Shown

/** A command that worked needs no word more. Another exit code is the program's own answer. */
export function runStateOf({ state, exit_code }: Pick<SandboxRun, 'state' | 'exit_code'>): Shown {
  if (state === 'waiting') return { look: 'building', word: 'Waiting' }
  if (state === 'running') return { look: 'building', word: 'Running' }
  if (state === 'failed') return { look: 'failed', word: 'Failed' }
  return exit_code
    ? { look: 'failed', word: `Exit code ${exit_code}` }
    : { look: 'live', word: 'Done' }
}

export const isOpen = ({ state }: { state: string }) => state !== 'done' && state !== 'failed'

/** How far it is from the server. Empty until it runs. */
export function isolationOf({ isolation }: Pick<Sandbox, 'isolation'>): string {
  if (!isolation) return '–'
  return isolation === 'gvisor' ? 'Own kernel (gVisor)' : "The server's kernel"
}

/** One image on each line, as the owner types them. */
export const imagesOf = (text: string) => [
  ...new Set(
    text
      .split(/[\s,]+/)
      .map((image) => image.trim())
      .filter(Boolean),
  ),
]

type Entered = { get: (name: string) => FormDataEntryValue | null }

/** What the form says. The server is asked for only if there are several. */
export const settingsOf = (form: Entered, saved: SandboxSettings): SandboxSettings => ({
  enabled: form.get('enabled') !== null,
  server_id: String(form.get('server_id') ?? saved.server_id),
  only_gvisor: form.get('only_gvisor') !== null,
  per_team: Number(form.get('per_team')),
  at_once: Number(form.get('at_once')),
  images: imagesOf(String(form.get('images') ?? '')),
})
