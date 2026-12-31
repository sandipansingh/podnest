import type { HeldVersion } from '../../api/schema'

type Says = Pick<HeldVersion, 'state' | 'problem' | 'until'>

/** What happens with a version that is not deployed yet: a title, and what it means. */
export function saysOf({ state, problem, until }: Says): { title: string; text: string } {
  if (state === 'failed') {
    return {
      title: 'Not deployed: a test failed',
      text: until
        ? 'If the test passes when it runs again at GitHub, this version is deployed by itself.'
        : 'Podnest stopped looking. Push again, or deploy it yourself.',
    }
  }
  if (state === 'no_tests') {
    return {
      title: 'Not deployed: it has no tests',
      text: 'GitHub shows no test for this commit. In the settings you can let such versions through.',
    }
  }
  if (state === 'unknown') {
    return {
      title: 'Not deployed: Podnest cannot see its tests',
      text: [problem, until ? 'Podnest asks again by itself.' : 'Podnest stopped asking.']
        .filter(Boolean)
        .join(' '),
    }
  }
  return until
    ? { title: 'Waiting for its tests', text: 'It is deployed as soon as all of them passed.' }
    : {
        title: 'Not deployed: its tests took over 2 hours',
        text: 'Podnest stopped looking. Push again, or deploy it yourself.',
      }
}
