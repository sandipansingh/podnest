import { GitCommitHorizontal } from 'lucide-react'
import { useState } from 'react'
import type { Service } from '../../api/schema'
import { Button, Field } from '../../ui'
import { focus } from '../../ui/fields'
import { FormWindow } from '../teams/parts'
import { FULL_ID } from './commit'
import { useStartDeploy } from './parts'

/** Deploys a commit that a person names, also one that was never deployed. */
export function CommitDeploy({ app }: { app: Service }) {
  const [open, setOpen] = useState(false)
  const start = useStartDeploy()
  const close = () => {
    setOpen(false)
    start.reset()
  }
  const send = (form: FormData) =>
    start.mutate({
      params: { path: { id: app.id } },
      body: { commit_sha: String(form.get('commit_sha')).trim() },
    })
  const where = app.source?.tag_pattern
    ? 'It must have a tag that this app follows'
    : app.source?.branch
      ? `It must be on the branch ${app.source.branch}`
      : 'It must be on the main branch of the repository'
  return (
    <>
      <Button look="go-soft" className="self-start" onClick={() => setOpen(true)}>
        <GitCommitHorizontal size={16} />
        Deploy a commit
      </Button>
      {open && (
        <FormWindow
          title={`Deploy a commit of ${app.name}`}
          action="Deploy"
          pending={start.isPending}
          error={start.error}
          fields={['commit_sha']}
          send={send}
          close={close}
        >
          <Field
            label="Commit"
            name="commit_sha"
            ref={focus}
            required
            pattern={FULL_ID}
            title="The full ID of a commit, with 40 characters"
            autoComplete="off"
            autoCapitalize="none"
            spellCheck={false}
            error={start.error}
            hint={`Its full ID, as your Git host shows it. ${where}.`}
          />
          <p className="text-muted">
            It is built with the settings and env vars of now. A later push is deployed as always.
          </p>
        </FormWindow>
      )}
    </>
  )
}
