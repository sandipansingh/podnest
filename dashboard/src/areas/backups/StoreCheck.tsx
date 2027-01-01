import { useState } from 'react'
import { api } from '../../api/client'
import { StateIcon } from '../../ui/State'
import { useRefresh } from './data'

type Result = 'running' | 'works' | 'slow' | { problem: string }

const LOOKS = {
  running: ['building', 'Podnest writes a small file there, reads it and removes it.'],
  works: ['live', 'It works.'],
  slow: [
    'building',
    'No answer after 15 seconds. Podnest tries one place at a time, so check it again in a minute.',
  ],
} as const

/** Tries places, and remembers what came out until the page is left. */
export function useStoreCheck() {
  const [results, setResults] = useState<Record<string, Result>>({})
  const refresh = useRefresh()
  const { mutateAsync } = api.useMutation('post', '/backup-stores/{id}/check')
  const check = async (id: string) => {
    const say = (result: Result) => setResults((all) => ({ ...all, [id]: result }))
    say('running')
    try {
      const answer = await mutateAsync({ params: { path: { id } } })
      say('finished' in answer && answer.finished ? 'works' : 'slow')
    } catch (error) {
      say({ problem: error instanceof Error ? error.message : 'It could not be checked.' })
    }
    await refresh('/backup-stores')
  }
  return { results, check }
}

export function CheckResult({ result }: { result: Result | undefined }) {
  const [look, words] =
    result === undefined
      ? []
      : typeof result === 'string'
        ? LOOKS[result]
        : (['failed', result.problem] as const)
  return (
    <output className="block">
      {look && (
        <span className="flex gap-2 pt-1 text-text">
          <span className="pt-0.5">
            <StateIcon look={look} />
          </span>
          <span className="wrap-anywhere">{words}</span>
        </span>
      )}
    </output>
  )
}
