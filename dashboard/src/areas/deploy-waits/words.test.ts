import { describe, expect, it } from 'vitest'
import { saysOf } from './words'

const says = (state: string, until: number | null, problem: string | null = null) =>
  saysOf({ state, until, problem })

describe('a version that is not deployed yet', () => {
  it('waits only while Podnest looks', () => {
    expect(says('running', 1).title).toBe('Waiting for its tests')
    expect(says('running', null).title).toContain('Not deployed')
  })

  it('says whether it can still go on by itself', () => {
    expect(says('failed', 1).text).toContain('by itself')
    expect(says('failed', null).text).toContain('stopped')
    expect(says('no_tests', 1).title).toContain('no tests')
  })

  it('repeats why GitHub could not be asked', () => {
    expect(says('unknown', 1, 'Set Checks to read-only.').text).toBe(
      'Set Checks to read-only. Podnest asks again by itself.',
    )
  })
})
