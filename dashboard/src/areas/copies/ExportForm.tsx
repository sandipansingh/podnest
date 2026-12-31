import { useMutation } from '@tanstack/react-query'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { client } from '../../api/client'
import type { Project } from '../../api/schema'
import { Confirm } from '../../ui/changes'
import { Check } from '../../ui/fields'
import { FormWindow } from '../teams/parts'
import { plainName } from './plan'
import { Warnings } from './Warnings'
import { zip } from './zip'

/** Downloads a project, for another Podnest or as Docker Compose files. */
export function ExportForm({ project, close }: { project: Project; close: () => void }) {
  const [compose, setCompose] = useState(false)
  const [with_secrets, setSecrets] = useState(false)
  const can = useCan()
  const place = { team_id: project.team_id, project_id: project.id }
  const may = (...permissions: string[]) => permissions.every((one) => can(one, place))
  // Only who could change a Compose project may see its file, as it can have a password in it.
  const everything = may('projects.export', 'services.update')
  const secrets = everything && may('env_vars.update', 'databases.update')
  const path = { id: project.id }
  const name = plainName(project.name)

  // `gcTime` forgets the files, because env vars are in them.
  const plain = useMutation({
    gcTime: 0,
    mutationFn: async () => {
      const query = { format: compose ? ('compose' as const) : ('podnest' as const) }
      const { data } = await client.GET('/projects/{id}/export', { params: { path, query } })
      if (data && 'files' in data) saveFiles(name, data.files)
      else save(`${name}.podnest.json`, 'application/json', JSON.stringify(data, null, 2))
    },
    onSuccess: close,
  })
  // It can hold passwords, so the server says first what is in it.
  const look = useMutation({
    mutationFn: async () => {
      const params = { path, query: { plan: true } }
      return (await client.POST('/projects/{id}/export', { params, body: { with_secrets } })).data
    },
  })
  const take = useMutation({
    gcTime: 0,
    mutationFn: async () => {
      const { data } = await client.POST('/projects/{id}/export', {
        params: { path },
        body: { with_secrets },
      })
      if (data && 'files' in data) saveFiles(name, data.files)
    },
    onSuccess: close,
  })

  return (
    <>
      <FormWindow
        title={`Export ${project.name}`}
        action="Download"
        pending={plain.isPending || look.isPending}
        error={compose && everything ? look.error : plain.error}
        fields={[]}
        send={() => (compose && everything ? look.mutate() : plain.mutate())}
        close={close}
      >
        <fieldset className="flex flex-col gap-3">
          <legend className="mb-2 font-medium">Where should it run?</legend>
          <Check
            type="radio"
            name="format"
            label="On another Podnest"
            hint="One file to import there. The values of secret env vars are not in it, and neither are data and domains."
            checked={!compose}
            onChange={() => setCompose(false)}
          />
          <Check
            type="radio"
            name="format"
            label="Without Podnest, with Docker Compose"
            hint={
              everything
                ? 'A zip file with a folder for each environment. Data is not in it. Its README says how to start.'
                : 'A zip file with a folder for each environment. Data, Compose projects and one-click services are not in it. Its README says how to start.'
            }
            checked={compose}
            onChange={() => setCompose(true)}
          />
        </fieldset>
        {compose && secrets && (
          <Check
            label="Include passwords and other secret values"
            hint={
              with_secrets
                ? 'Everyone who has the file can read them.'
                : 'Without this, the files only name them, and you fill them in.'
            }
            checked={with_secrets}
            onChange={(event) => setSecrets(event.target.checked)}
          />
        )}
      </FormWindow>
      {look.isSuccess && (
        <Confirm
          title={
            with_secrets
              ? `Export ${project.name} with its secret values?`
              : `Export ${project.name}?`
          }
          action="Download files"
          pending={take.isPending}
          error={take.error}
          onConfirm={() => take.mutate()}
          close={() => {
            look.reset()
            take.reset()
          }}
        >
          <Warnings answer={look.data} />
        </Confirm>
      )}
    </>
  )
}

/** In a folder of their own, so that unpacking does not mix them with other files. */
function saveFiles(name: string, files: Record<string, string>) {
  const inFolder = Object.entries(files).map(([path, text]) => [`${name}/${path}`, text])
  save(`${name}.zip`, 'application/zip', zip(Object.fromEntries(inFolder)))
}

function save(name: string, type: string, content: BlobPart) {
  const url = URL.createObjectURL(new Blob([content], { type }))
  const link = document.createElement('a')
  link.href = url
  link.download = name
  link.click()
  // Safari still reads it for a moment.
  setTimeout(() => URL.revokeObjectURL(url), 10_000)
}
