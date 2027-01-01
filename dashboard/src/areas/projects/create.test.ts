import { expect, test, vi } from 'vitest'
import { createApp, type Steps } from './create'

const plan = {
  app: { environment_id: 'env_1', kind: 'app' as const, name: 'Web' },
  vars: [
    { name: 'A', value: '1' },
    { name: 'B', value: '2' },
  ],
  deploy: true,
}

function steps(over: Partial<Steps> = {}) {
  const log: string[] = []
  const all: Steps = {
    create: async () => {
      log.push('create')
      return 'svc_1'
    },
    setVar: async (id, { name }) => {
      log.push(`${id} ${name}`)
    },
    makeKey: async (id) => {
      log.push(`key ${id}`)
    },
    deploy: async (id) => {
      log.push(`deploy ${id}`)
    },
    ...over,
  }
  return { log, all }
}

test('the env vars are there before the first deploy', async () => {
  const { log, all } = steps()
  expect(await createApp(plan, all)).toEqual({ id: 'svc_1' })
  expect(log).toEqual(['create', 'svc_1 A', 'svc_1 B', 'deploy svc_1'])
})

test('an app over SSH gets a key, and a person adds it before the first deploy', async () => {
  const { log, all } = steps()
  const app = { ...plan.app, source: { kind: 'git' as const, repo: 'git@git.example:a.git' } }
  expect(await createApp({ ...plan, app }, all)).toEqual({ id: 'svc_1', needsKey: true })
  expect(log).toEqual(['create', 'svc_1 A', 'svc_1 B', 'key svc_1'])
})

test('without deploying', async () => {
  const { log, all } = steps()
  await createApp({ ...plan, deploy: false }, all)
  expect(log).toEqual(['create', 'svc_1 A', 'svc_1 B'])
})

test('if the app cannot be made, nothing else happens', async () => {
  const create = vi.fn().mockRejectedValue(new Error('no'))
  const { log, all } = steps({ create })
  await expect(createApp(plan, all)).rejects.toThrow('no')
  expect(log).toEqual([])
})

test('if an env var fails, the app is not deployed and its ID is known', async () => {
  const problem = new Error('no')
  const setVar = vi.fn().mockResolvedValueOnce(undefined).mockRejectedValueOnce(problem)
  const { log, all } = steps({ setVar })
  expect(await createApp(plan, all)).toEqual({ id: 'svc_1', failed: 'the env var B', problem })
  expect(log).toEqual(['create'])
})

test('if the files do not arrive, the app is kept and the upload is named', async () => {
  const problem = new Error('no')
  const deploy = vi.fn().mockRejectedValue(problem)
  const { all } = steps({ deploy })
  const files = { ...plan, app: { ...plan.app, source: { kind: 'upload' as const } } }
  expect(await createApp(files, all)).toEqual({ id: 'svc_1', failed: 'the upload', problem })
})

test('if the deploy fails to start, the app is kept', async () => {
  const problem = new Error('no')
  const deploy = vi.fn().mockRejectedValue(problem)
  const { all } = steps({ deploy })
  expect(await createApp(plan, all)).toEqual({ id: 'svc_1', failed: 'the deploy', problem })
})
