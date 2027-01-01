import { expect, test } from 'vitest'
import { chosen, hasMany, planOf } from './deploy-all'

const answer = (after: object, warnings: string[] = []) => ({
  plan_id: null,
  change: { before: null, after, warnings },
})

test('a look first says what gets a deploy and what does not', () => {
  const seen = answer({ environment: 'production', deploys: ['Web'], deploys_again: ['Api'] }, [
    '"Blog" is left out. Someone stopped it. Start it first.',
  ])
  expect(planOf(seen)).toEqual({
    fresh: ['Web'],
    again: ['Api'],
    notes: ['"Blog" is left out. Someone stopped it. Start it first.'],
  })
  expect(planOf(undefined)).toEqual({ fresh: [], again: [], notes: [] })
})

test('live ones are deployed again only if somebody wants it, or if all are live', () => {
  const plan = { fresh: ['Web'], again: ['Api', 'Blog'], notes: [] }
  expect(chosen(plan, false)).toEqual({ count: 1, only_not_live: true })
  expect(chosen(plan, true)).toEqual({ count: 3, only_not_live: false })
  expect(chosen({ ...plan, fresh: [] }, false)).toEqual({ count: 2, only_not_live: false })
})

test('the button is there for two or more that have deploys', () => {
  const of = (...kinds: ('app' | 'compose' | 'database' | 'template')[]) =>
    hasMany(kinds.map((kind) => ({ kind })))
  expect(of('app', 'compose')).toBe(true)
  expect(of('app', 'database', 'template')).toBe(false)
})
