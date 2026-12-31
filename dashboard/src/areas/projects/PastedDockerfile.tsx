import { useState } from 'react'
import { api } from '../../api/client'
import type { AppSettings, Service } from '../../api/schema'
import { Button, Field, Problem } from '../../ui'
import { offerUndo } from '../../ui/changes'
import { CopyButton } from '../../ui/Copy'
import { TextArea } from '../../ui/fields'
import { Window } from '../../ui/Window'
import { useRefresh } from './data'

const EXAMPLE = `FROM node:24-alpine
WORKDIR /app
RUN npm install --global serve
COPY <<EOF index.html
<h1>Hello</h1>
EOF
CMD ["serve", "-l", "8080"]`

const HINT =
  'It has no files beside it, so COPY of a file does not work. Get your code with RUN git clone, or write small files with COPY <<EOF. Its lines can show in the build log, so put passwords in env vars.'

type FieldProps = { text?: string | undefined; error: unknown }

/** The field `dockerfile`. */
export function DockerfileField({ text, error }: FieldProps) {
  return (
    <TextArea
      key="dockerfile"
      label="Dockerfile"
      name="dockerfile"
      required
      rows={16}
      wrap="off"
      defaultValue={text}
      placeholder={EXAMPLE}
      hint={HINT}
      error={error}
    />
  )
}

/** The answer can hold passwords, so nothing keeps it after this page. */
const useShow = (done: (text: string) => void) => {
  const show = api.useMutation('post', '/services/{id}/dockerfile/show', {
    gcTime: 0,
    onSuccess: (answer) => {
      if (!('dockerfile' in answer)) return
      done(answer.dockerfile)
      show.reset()
    },
  })
  return show
}

/** The text of an app that has one already. It is only read when somebody asks for it. */
export function SavedDockerfile(props: {
  app: Service
  mayEdit: boolean
  /** The text in the field, or nothing while there is no field. */
  shown: string | undefined
  change: (text: string) => void
  error: unknown
}) {
  const { app, shown, change } = props
  const show = useShow(change)
  if (shown !== undefined) return <DockerfileField text={shown} error={props.error} />
  return (
    <div className="flex flex-col items-start gap-2">
      <p className="font-medium">Dockerfile</p>
      <p className="text-muted">
        {props.mayEdit
          ? 'It can hold passwords, so it is written to the history who opens it.'
          : 'It was pasted in. Your role does not allow to read it.'}
      </p>
      {props.mayEdit && (
        <div className="flex flex-wrap gap-2">
          <Button
            look="plain"
            disabled={show.isPending}
            onClick={() => show.mutate({ params: { path: { id: app.id } }, body: {} })}
          >
            Open the Dockerfile
          </Button>
          <Button look="plain" onClick={() => change('')}>
            Paste a new one
          </Button>
        </div>
      )}
      <Problem error={show.error} />
    </div>
  )
}

/** What can be chosen for the build of a pasted Dockerfile. */
export function PastedBuild(props: { settings: Partial<AppSettings>; error: unknown }) {
  const build = props.settings.build ?? { method: 'auto' }
  const known = build.method === 'dockerfile' ? build : undefined
  const [stage, setStage] = useState(known?.stage ?? '')
  return (
    <>
      <input type="hidden" name="method" value={known || stage ? 'dockerfile' : 'auto'} />
      <input type="hidden" name="build" value={known?.path ?? 'Dockerfile'} />
      <Field
        label="Stage"
        name="stage"
        autoCapitalize="none"
        value={stage}
        onChange={(event) => setStage(event.target.value)}
        hint="Stops at this stage of the Dockerfile, the name after AS. Empty means the last one."
        error={props.error}
      />
    </>
  )
}

/** Shows the text that one version was made from. */
export function VersionDockerfile(props: { app: Service; deployId: string; number: number }) {
  const { app, deployId, number } = props
  const [text, setText] = useState<string>()
  const refresh = useRefresh()
  const show = useShow(setText)
  const { reset } = show
  const problem: unknown = show.error
  const use = api.useMutation('patch', '/services/{id}', {
    gcTime: 0,
    onSuccess: async (answer) => {
      offerUndo('Saved. The next deploy uses it.', answer)
      setText(undefined)
      await refresh()
    },
  })
  const close = () => {
    use.reset()
    setText(undefined)
  }
  return (
    <>
      <Button
        look="plain"
        aria-label="Show the Dockerfile of this deploy"
        title="It can hold passwords, so it is written to the history who opens it"
        disabled={show.isPending}
        onClick={() =>
          show.mutate({ params: { path: { id: app.id } }, body: { deploy_id: deployId } })
        }
      >
        Dockerfile
      </Button>
      {problem !== null && (
        <Window title="The Dockerfile was not opened" close={reset}>
          <Problem error={problem} />
        </Window>
      )}
      {text !== undefined && (
        <Window wide title={`Dockerfile of deploy ${number}`} close={close}>
          <pre
            // So that the keyboard can scroll it.
            // oxlint-disable-next-line jsx-a11y/no-noninteractive-tabindex
            tabIndex={0}
            aria-label="Dockerfile"
            className="max-h-[60dvh] overflow-auto rounded-md border border-line bg-page px-4 py-3 font-mono text-[13px]/5 [font-variant-ligatures:none]"
          >
            {text}
          </pre>
          <Problem error={use.error} />
          <div className="flex flex-wrap justify-end gap-2">
            <CopyButton text={text} label="the Dockerfile" />
            {app.source?.kind === 'inline' && (
              <Button
                look="plain"
                disabled={use.isPending}
                onClick={() =>
                  use.mutate({ params: { path: { id: app.id } }, body: { dockerfile: text } })
                }
              >
                Use it for the next deploy
              </Button>
            )}
            <Button onClick={close}>Close</Button>
          </div>
        </Window>
      )}
    </>
  )
}
