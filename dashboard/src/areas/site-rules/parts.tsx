import { type FormEvent, type ReactNode, useId } from 'react'
import { api } from '../../api/client'
import type { EditSiteRules, Service, SiteRules as Rules } from '../../api/schema'
import { offerUndo } from '../../ui/changes'
import { useRefresh } from '../projects/data'

export type Part = { app: Service; rules: Rules; mayEdit: boolean }

export function useSave(app: Service, done?: () => void) {
  const refresh = useRefresh()
  // `gcTime` forgets the password as soon as the page is closed.
  const save = api.useMutation('patch', '/services/{id}/site-rules', {
    gcTime: 0,
    onSuccess: async (answer) => {
      done?.()
      offerUndo('Saved. It takes a few seconds until visitors notice.', answer)
      await refresh()
    },
  })
  const send = (body: EditSiteRules) => save.mutate({ params: { path: { id: app.id } }, body })
  return { send, error: save.error, pending: save.isPending, reset: save.reset }
}

export function Section(props: { title: string; about: string; children: ReactNode }) {
  const id = useId()
  return (
    <section aria-labelledby={id} className="flex max-w-lg flex-col items-stretch gap-3">
      <h2 id={id} className="font-medium">
        {props.title}
      </h2>
      <p className="text-muted">{props.about}</p>
      {props.children}
    </section>
  )
}

export const read = (event: FormEvent<HTMLFormElement>) => {
  event.preventDefault()
  const form = new FormData(event.currentTarget)
  return (name: string) => String(form.get(name) ?? '')
}
