import { ImageUp } from 'lucide-react'
import { type ChangeEvent, type ComponentProps, useRef, useState } from 'react'
import { api } from '../../api/client'
import type { Service } from '../../api/schema'
import { Button, Load, Panel, Problem } from '../../ui'
import { Section } from '../../ui/Card'
import { offerUndo } from '../../ui/changes'
import type { Tile } from '../../ui/Tile'
import { useRefresh } from '../projects/data'
import { AppTile, useIcons } from './AppTile'
import { NoteForm, useMayWrite, useNote } from './Note'
import { iconFrom, pictureProblem, PICTURES } from './picture'

type Props = {
  app: Service
  team_id: string | undefined
  /** What its tile shows without an own icon. */
  tile: Pick<ComponentProps<typeof Tile>, 'of' | 'mark' | 'name'>
}

/** The note and the own icon of an app, on its settings. */
export function NoteAndIcon({ app, team_id, tile }: Props) {
  const note = useNote(app.id)
  const mayWrite = useMayWrite({ app, team_id })
  return (
    <Section title="Note and icon" about="They change nothing about how it runs.">
      <Panel>
        <div className="flex flex-col gap-6">
          <Icon app={app} tile={tile} mayWrite={mayWrite} />
          <Load query={note}>
            {({ text }) => (
              // A new text from the server, for example after an undo, starts the form again.
              <NoteForm key={text} app={app} saved={text ?? ''} mayWrite={mayWrite} />
            )}
          </Load>
        </div>
      </Panel>
    </Section>
  )
}

function Icon({ app, tile, mayWrite }: Omit<Props, 'team_id'> & { mayWrite: boolean }) {
  const input = useRef<HTMLInputElement>(null)
  const [wrong, setWrong] = useState<string>()
  const refresh = useRefresh()
  const own = useIcons().data?.items.some((one) => one.service_id === app.id)
  const save = api.useMutation('put', '/services/{id}/icon', {
    onSuccess: async (answer, { body }) => {
      offerUndo(body.picture ? 'The icon was saved.' : 'The icon was taken away.', answer)
      await refresh()
    },
  })
  const send = (picture: string | null) =>
    save.mutate({ params: { path: { id: app.id } }, body: { picture } })

  const read = async ({ target }: ChangeEvent<HTMLInputElement>) => {
    const file = target.files?.[0]
    // So that the same file can be chosen again.
    target.value = ''
    if (!file) return
    const problem = pictureProblem(file)
    save.reset()
    setWrong(problem)
    if (problem) return
    try {
      send(await iconFrom(file))
    } catch {
      setWrong('This picture could not be read.')
    }
  }

  return (
    <div className="flex flex-wrap items-center gap-4">
      <AppTile id={app.id} size="large" {...tile} />
      <div className="min-w-48 flex-1">
        <p className="font-medium">Icon</p>
        <p role={wrong ? 'alert' : undefined} className={wrong ? 'text-failed' : 'text-muted'}>
          {wrong ?? 'A PNG, JPEG or WebP picture. It is made small before it is sent.'}
        </p>
        <Problem error={save.error} />
      </div>
      {mayWrite && (
        <div className="flex flex-wrap gap-2">
          <input
            ref={input}
            type="file"
            aria-label="Icon"
            tabIndex={-1}
            accept={PICTURES.join()}
            onChange={read}
            className="hidden"
          />
          <Button look="plain" disabled={save.isPending} onClick={() => input.current?.click()}>
            <ImageUp size={16} />
            {own ? 'Change icon' : 'Choose an icon'}
          </Button>
          {own && (
            <Button look="danger-soft" disabled={save.isPending} onClick={() => send(null)}>
              Remove icon
            </Button>
          )}
        </div>
      )}
    </div>
  )
}
