import type { NewService } from '../../api/schema'
import type { Var } from './env-file'
import { isOverSsh } from './source'

export type Plan = { app: NewService; vars: Var[]; deploy: boolean }

export type Steps = {
  /** Gives the ID of the new app. */
  create: (app: NewService) => Promise<string>
  setVar: (id: string, item: Var) => Promise<unknown>
  makeKey: (id: string) => Promise<unknown>
  deploy: (id: string) => Promise<unknown>
}

/**
 * The app is there. If `failed` is set, this step did not work. With `needsKey`, a person has to add
 * the new deploy key at the Git host before the first deploy.
 */
export type Created = { id: string; failed?: string; problem?: unknown; needsKey?: boolean }

/**
 * Makes an app, sets its env vars and only then deploys it. Fails only if there is no app, so
 * trying again never makes a second one.
 */
export async function createApp({ app, vars, deploy }: Plan, steps: Steps): Promise<Created> {
  const id = await steps.create(app)
  let step = ''
  try {
    for (const item of vars) {
      step = `the env var ${item.name}`
      await steps.setVar(id, item)
    }
    if (isOverSsh(app.source)) {
      step = 'the deploy key'
      await steps.makeKey(id)
      return { id, needsKey: true }
    }
    step = app.source?.kind === 'upload' ? 'the upload' : 'the deploy'
    if (deploy) await steps.deploy(id)
    return { id }
  } catch (problem) {
    return { id, failed: step, problem }
  }
}
