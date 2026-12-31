import type { NewService } from '../../api/schema'
import type { Var } from './env-file'

export type Plan = { app: NewService; vars: Var[]; deploy: boolean }

export type Steps = {
  /** Gives the ID of the new app. */
  create: (app: NewService) => Promise<string>
  setVar: (id: string, item: Var) => Promise<unknown>
  deploy: (id: string) => Promise<unknown>
}

/** The app is there, but the step in `failed` did not work. */
export type Created = { id: string; failed?: string; problem?: unknown }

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
    step = app.source?.kind === 'upload' ? 'the upload' : 'the deploy'
    if (deploy) await steps.deploy(id)
    return { id }
  } catch (problem) {
    return { id, failed: step, problem }
  }
}
