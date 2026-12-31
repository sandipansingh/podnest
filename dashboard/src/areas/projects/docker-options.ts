import { ApiError } from '../../api/client'
import type { DockerOptions } from '../../api/schema'
import type { Form } from './settings'

/** What is saved holds only what somebody chose. */
export type Options = Partial<DockerOptions>

/** The options with several entries, as text with one entry on each line. */
export const linesOf = ({ tmpfs, ulimits, sysctls, hosts, keep_rights }: Options) => ({
  tmpfs: lines(tmpfs, ([path, mb]) => `${path} ${mb}`),
  ulimits: lines(ulimits, ([name, { soft, hard }]) =>
    soft === hard ? `${name} ${soft}` : `${name} ${soft} ${hard}`,
  ),
  sysctls: lines(sysctls, ([name, value]) => `${name}=${value}`),
  hosts: lines(hosts, ([name, address]) => `${name} ${address}`),
  keep_rights: (keep_rights ?? []).join('\n'),
})

const lines = <T>(all: Record<string, T> | undefined, line: (entry: [string, T]) => string) =>
  Object.entries(all ?? {})
    .map(line)
    .join('\n')

/** Reads the form. What is left out is as Docker does it. The server checks the values. */
export function optionsOf(form: Form): Options {
  const options: Options = {}
  if (form.user) options.user = form.user
  if (form.working_dir) options.working_dir = form.working_dir
  if (form.shm_mb) options.shm_mb = Number(form.shm_mb)
  if (form.stop_signal) options.stop_signal = form.stop_signal
  if (form.stop_seconds) options.stop_seconds = Number(form.stop_seconds)
  for (const name of ['read_only', 'init', 'drop_rights'] as const) {
    if (form[name]) options[name] = true
  }
  const tmpfs = read(form, 'tmpfs', /^(\S+)\s+(\d+)$/, '/tmp 64', ([mb]) => Number(mb))
  const ulimits = read(
    form,
    'ulimits',
    /^(\S+)\s+(-?\d+)(?:\s+(-?\d+))?$/,
    'nofile 1024 4096',
    ([soft, hard]) => ({ soft: Number(soft), hard: Number(hard ?? soft) }),
  )
  const text = ([value]: (string | undefined)[]) => value ?? ''
  const example = 'net.core.somaxconn=1024'
  const sysctls = read(form, 'sysctls', /^([^\s=]+)\s*=\s*(.+)$/, example, text)
  const hosts = read(form, 'hosts', /^(\S+)\s+(\S+)$/, 'old.example.com 10.1.2.3', text)
  if (tmpfs) options.tmpfs = tmpfs
  if (ulimits) options.ulimits = ulimits
  if (sysctls) options.sysctls = sysctls
  if (hosts) options.hosts = hosts
  const keep = (form.keep_rights ?? '').split(/[\s,]+/).filter(Boolean)
  if (options.drop_rights && keep.length > 0) options.keep_rights = keep
  return options
}

/** Reads one entry from each line, or nothing if there is none. The first group is its name. */
function read<T>(
  form: Form,
  field: string,
  shape: RegExp,
  example: string,
  valueOf: (rest: (string | undefined)[]) => T,
): Record<string, T> | undefined {
  const found = new Map<string, T>()
  for (const line of (form[field] ?? '').split('\n').map((one) => one.trim())) {
    if (!line) continue
    const [, name, ...rest] = shape.exec(line) ?? []
    if (!name) throw new ApiError('invalid', `“${line}” does not look like: ${example}`, field)
    if (found.has(name)) throw new ApiError('invalid', `${name} is there twice.`, field)
    found.set(name, valueOf(rest))
  }
  return found.size > 0 ? Object.fromEntries(found) : undefined
}
