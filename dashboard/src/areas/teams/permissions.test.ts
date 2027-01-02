import { expect, test } from 'vitest'
import { BY_NAME, type Role } from '../../api/access'
import { holds, inWords, mayGive, things, toggle } from './permissions'

const role = (permissions: string[], project_id?: string): Role => ({
  id: 'team_1',
  name: 'Shop',
  role: 'Own',
  permissions,
  project_id,
})

test('a wildcard holds what it covers, and nothing more', () => {
  expect(holds(['*'], 'projects.*')).toBe(true)
  expect(holds(['*.read'], 'projects.read')).toBe(true)
  expect(holds(['*.read'], 'projects.update')).toBe(false)
  expect(holds(['projects.*'], 'projects.delete')).toBe(true)
  expect(holds(['servers.*'], 'servers.mount')).toBe(true)
  expect(holds(['servers.*'], 'servers.host_network')).toBe(false)
  expect(holds(['*'], 'servers.host_network')).toBe(true)
  expect(holds(['servers.host_network'], 'servers.host_network')).toBe(true)
  expect(holds(['projects.read'], 'projects.*')).toBe(false)
  expect(holds(['projects.read'], '*.read')).toBe(false)
  expect(holds(['*.read'], '*')).toBe(false)
})

test('nobody gives more than they have, or in another place', () => {
  const admin = [role(['*.read', 'projects.*'])]
  expect(mayGive(admin, ['*.read', 'projects.create'], { team_id: 'team_1' })).toBe(true)
  expect(mayGive(admin, ['*'], { team_id: 'team_1' })).toBe(false)
  expect(mayGive(admin, ['*.read'], { team_id: 'team_2' })).toBe(false)

  const ofOneProject = [role(['*'], 'prj_1')]
  expect(mayGive(ofOneProject, ['*'], { team_id: 'team_1' })).toBe(false)
  expect(mayGive(ofOneProject, ['*'], { team_id: 'team_1', project_id: 'prj_1' })).toBe(true)
})

test('permissions are said in words', () => {
  expect(inWords('*')).toBe('Everything')
  expect(inWords('*.read')).toBe('Read everything')
  expect(inWords('env_vars.*')).toBe('Env vars: everything')
  expect(inWords('deploys.rollback')).toBe('Deploys: go back')
  expect(inWords('sandboxes.run')).toBe('Sandboxes: run commands')
  expect(inWords('servers.run')).toBe('Servers: run commands as root')
  expect(inWords('servers.*')).toBe(
    'Servers: everything but its network in apps and the addresses for databases (full control)',
  )
  expect(inWords('servers.host_network')).toBe(
    'Servers: use its network in apps (reaches all apps)',
  )
  // One that this page does not know yet is still shown.
  expect(inWords('robots.dance')).toBe('robots.dance')
})

test('a wider permission takes the place of those it covers', () => {
  expect(toggle(['projects.read', 'logs.read'], 'projects.*')).toEqual(['logs.read', 'projects.*'])
  expect(toggle(['projects.read', 'deploys.create'], '*.read')).toEqual([
    '*.read',
    'deploys.create',
  ])
  // What has to be named stays beside the wide one.
  expect(toggle(['servers.host_network', 'servers.read'], 'servers.*')).toEqual([
    'servers.*',
    'servers.host_network',
  ])
  expect(toggle(['*.read'], '*.read')).toEqual([])
  expect(toggle(['robots.dance'], 'projects.read')).toEqual(['projects.read', 'robots.dance'])
})

test('every permission is listed once', () => {
  const all = things.flatMap((thing) => thing.verbs.map((verb) => `${thing.name}.${verb}`))
  expect(new Set(all).size).toBe(all.length)
})

/**
 * The permissions that the server's code asks for. They stand there in these ways: an action's
 * `PERMISSION`, a route's `require`, `allows` or `with`, and what an action `needs` besides its own.
 * A name such as `ON_SERVER` is looked up in the same file.
 */
function asked() {
  const code = import.meta.glob<string>('../../../../crates/*/src/**/*.rs', {
    query: '?raw',
    import: 'default',
    eager: true,
  })
  const found = new Set<string>()
  /** Every text that could be a permission, but for the names of actions. */
  const named = new Set<string>()
  for (const [path, text] of Object.entries(code)) {
    if (/tests?\.rs$|\/tests?\//.test(path)) continue
    const real = text.split(/#\[cfg\(test\)\]\s*mod \w+ \{/)[0]!
    for (const [, before, name] of real.matchAll(/(\w+: &'static str = )?"([a-z_]+\.[a-z_]+)"/g))
      if (!before?.startsWith('NAME')) named.add(name!)
    const uses = [
      /\bPERMISSION: &(?:'static )?str =\s*([^;]+);/g,
      /\.(?:require|allows)\(\s*([^,]+),/g,
      /\.with\([^,()]+,\s*([^,]+),/g,
      /\(\s*("[a-z_]+\.[a-z_]+"|[A-Z_]+)\.(?:to_owned|into)\(\),/g,
    ]
    // Elsewhere such a pair is something else, such as a file and its text.
    if (!path.includes('/actions/')) uses.pop()
    for (const [, name = ''] of uses.flatMap((use) => [...real.matchAll(use)])) {
      const value = /^[A-Z_]+$/.test(name)
        ? new RegExp(`const ${name}: &(?:'static )?str =\\s*([^;]+);`).exec(real)?.[1]
        : name
      const permission = /^"([a-z_]+\.[a-z_]+)"$/.exec(value ?? '')?.[1]
      if (permission) found.add(permission)
    }
  }
  return { wanted: found, named }
}

/** These have no box on purpose. */
const WITHOUT_BOX = [
  // A key of a team can do everything there, so it asks for every right at once.
  'api_keys.create',
  // Everyone may change their own account, and no role is asked.
  'me.api_keys',
  'me.delete',
  'me.update',
  // Only for somebody at the server's own terminal.
  'system.recover',
]

test('every permission that the server asks for has a box, and no box is for nothing', () => {
  const offered = things.flatMap(({ name, verbs }) => verbs.map((verb) => `${name}.${verb}`))
  const { wanted, named } = asked()
  // Each is written in another way, so this fails if one of them is no longer found.
  for (const one of ['servers.mount', 'servers.run', 'servers.protect', 'tags.read'])
    expect(wanted).toContain(one)
  for (const one of WITHOUT_BOX) expect(wanted).toContain(one)
  const missing = [...wanted].filter((one) => !offered.includes(one) && !WITHOUT_BOX.includes(one))
  expect(missing.toSorted()).toEqual([])
  expect(offered.filter((one) => !named.has(one))).toEqual([])
})

test('what must be given by its name is the same here and on the server', () => {
  const [code = ''] = Object.values(
    import.meta.glob<string>('../../../../crates/actions/src/permission.rs', {
      query: '?raw',
      import: 'default',
      eager: true,
    }),
  )
  const list = /const BY_NAME: \[&str; \d+\] = \[([^\]]*)\]/.exec(code)?.[1] ?? ''
  expect([...list.matchAll(/"([^"]+)"/g)].map(([, name]) => name)).toEqual(BY_NAME)
  for (const name of BY_NAME) {
    const [thing, verb] = name.split('.')
    for (const wide of [`${thing}.*`, `*.${verb}`, '*.read'])
      expect(holds([wide], name)).toBe(false)
    for (const full of ['*', '*.*', name]) expect(holds([full], name)).toBe(true)
  }
})
