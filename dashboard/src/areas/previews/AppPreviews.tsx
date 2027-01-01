import { Link } from '@tanstack/react-router'
import { type FormEvent, useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { Preview, Project, Service } from '../../api/schema'
import { Button, Empty, Field, Load, Panel, Problem } from '../../ui'
import { Confirm, offerUndo } from '../../ui/changes'
import { Check, focus, Select, TextArea } from '../../ui/fields'
import { CommitId } from '../deploys/CommitId'
import { ago, isRunning } from '../deploys/words'
import { useEnvironments, useRefresh } from '../projects/data'
import { PreviewData, Retry } from './PreviewData'
import { PreviewVars } from './PreviewVars'
import {
  canHear,
  changedText,
  endOf,
  isBranch,
  linesOf,
  liveData,
  MOST,
  nameOf,
  ofImage,
  originOf,
  stateOf,
  thingOf,
  urlsOf,
} from './preview'
import { Window } from '../../ui/Window'

const LOOKS = {
  live: 'bg-live-bg text-live',
  building: 'bg-building-bg text-building',
  failed: 'bg-failed-bg text-failed',
  asleep: 'bg-asleep-bg text-asleep',
}

/** The previews of one app, inside the app's page. */
export default function AppPreviews({ app, project }: { app: Service; project: Project }) {
  const environments = useEnvironments(project.id)
  const mayChange = useMay(app, project)('services.update')
  return (
    <Load query={environments}>
      {(all) =>
        all.find(({ id }) => id === app.environment_id)?.kind === 'preview' ? (
          <Empty>
            This {thingOf(app)} is a preview itself. What you set here, such as an env var, counts
            only for this preview.
          </Empty>
        ) : (
          <div className="flex flex-col gap-8">
            <Switch app={app} project={project} />
            <OfBranches app={app} project={project} />
            {app.kind === 'compose' ? (
              <OwnVolumes />
            ) : (
              <PreviewData app={app} project={project} mayChange={mayChange} />
            )}
            <PreviewVars app={app} project={project} />
            <Refused app={app} />
            <List app={app} project={project} />
          </div>
        )
      }
    </Load>
  )
}

function useMay(app: Service, project: Project) {
  const can = useCan()
  const place = {
    team_id: project.team_id,
    project_id: app.project_id,
    environment_id: app.environment_id,
  }
  return (permission: string) => can(permission, place)
}

/** What the previews of a Compose project start with. There is nothing to choose. */
function OwnVolumes() {
  return (
    <section aria-labelledby="previews-data" className="flex flex-col gap-3">
      <h2 id="previews-data" className="font-medium">
        Data of previews
      </h2>
      <Panel>
        <ul className="list-disc pl-5 text-muted">
          <li>Each preview has empty volumes of its own. Those of this project stay untouched.</li>
          <li>Removing a preview removes its volumes too.</li>
          <li>It opens no ports of the server, and gets no folders of the server.</li>
        </ul>
      </Panel>
    </section>
  )
}

/** Whether pull requests get previews, what limits there are, and the switch for it. */
function Switch({ app, project }: { app: Service; project: Project }) {
  const refresh = useRefresh()
  const may = useMay(app, project)
  const [asking, setAsking] = useState(false)
  const here = { params: { path: { id: app.id } } }
  const settings = api.useQuery('get', '/services/{id}/previews/settings', here)
  const change = api.useMutation('patch', '/services/{id}/previews/settings', {
    onSuccess: async (answer, { body }) => {
      setAsking(false)
      offerUndo(changedText(app.name, body), answer)
      await refresh()
    },
  })
  const close = () => {
    setAsking(false)
    change.reset()
  }
  const failed: unknown = change.error
  const hears = canHear(app.source)
  const thing = thingOf(app)

  return (
    <section aria-labelledby="previews-switch" className="flex flex-col gap-3">
      <h2 id="previews-switch" className="font-medium">
        Previews of pull requests
      </h2>
      <Load query={settings}>
        {({ on, comments, data, only_touched, label, any_base }) => (
          <Panel>
            <div className="flex flex-col items-start gap-3">
              <p>
                <strong className="font-medium">{on ? 'On' : 'Off'}: </strong>
                {on
                  ? `each pull request${label ? ` with the label ${label}` : ''} gets its own copy of this ${thing}, at its own address.`
                  : `pull requests get no copy of this ${thing}.`}
              </p>
              <ul className="list-disc pl-5 text-muted">
                <li>A push updates the copy. Closing the pull request removes it.</li>
                <li>
                  At most {MOST} previews run at once, those of branches too. {MOST} more from other
                  repositories can wait for an approval.
                </li>
                <li>
                  With <code className="font-mono">[skip preview]</code> in its title, a pull
                  request gets none.
                </li>
                <li>Previews count for the limits of the team and the project.</li>
              </ul>
              {!hears && ofImage(app.source) && (
                <p className="text-muted">
                  This app runs a finished image. Your CI job asks for each preview with a tag and
                  the number of the pull request, or you make one below.
                </p>
              )}
              {!hears && !ofImage(app.source) && (
                <p className={on ? 'text-failed' : 'text-muted'}>
                  Podnest does not hear about pull requests of this {thing}. Its code has to come
                  from a{' '}
                  <Link to="/connections" className="underline">
                    connected Git host
                  </Link>
                  .
                </p>
              )}
              {on && hears && (
                <Check
                  label="Write the address as a comment on the pull request"
                  hint="Podnest writes one comment and keeps it up to date. Everyone who can see the pull request can read it. The Git connection must be allowed to write comments."
                  checked={comments}
                  disabled={change.isPending || !may('services.update')}
                  onChange={() => change.mutate({ ...here, body: { comments: !comments } })}
                />
              )}
              {on && hears && Boolean(app.source?.watch_paths?.length) && (
                <Check
                  label="Only for pull requests that change what this app watches"
                  hint={`The others get no copy of this ${thing}. The folders are in its settings, under "Only if one of these changed".`}
                  checked={only_touched}
                  disabled={change.isPending || !may('services.update')}
                  onChange={() => change.mutate({ ...here, body: { only_touched: !only_touched } })}
                />
              )}
              {on && hears && (
                <Check
                  label="Also pull requests into other branches"
                  hint={`Such as one into the branch of another pull request. Without it, only those into the branch of this ${thing} get a preview.`}
                  checked={any_base}
                  disabled={change.isPending || !may('services.update')}
                  onChange={() => change.mutate({ ...here, body: { any_base: !any_base } })}
                />
              )}
              {on && hears && (
                <form
                  key={label ?? ''}
                  className="flex w-full max-w-120 flex-col items-start gap-2"
                  onSubmit={(event) => {
                    event.preventDefault()
                    const form = new FormData(event.currentTarget)
                    change.mutate({ ...here, body: { label: String(form.get('label')).trim() } })
                  }}
                >
                  <div className="w-full">
                    <Field
                      label="Only with this label"
                      name="label"
                      defaultValue={label ?? ''}
                      placeholder="Empty: every pull request"
                      autoComplete="off"
                      disabled={!may('services.update')}
                      hint="A pull request gets its preview with the label, and loses it with the label. Works with GitHub, GitLab, Gitea and Forgejo."
                      error={change.error}
                    />
                  </div>
                  {may('services.update') && (
                    <Button type="submit" look="plain" disabled={change.isPending}>
                      Save label
                    </Button>
                  )}
                </form>
              )}
              {Boolean(failed) && !asking && <Problem error={failed} fields={['label']} />}
              {may('services.update') && (on || hears) && (
                <Button look={on ? 'warn-soft' : 'go-soft'} onClick={() => setAsking(true)}>
                  {on ? 'Switch previews off' : 'Switch previews on'}
                </Button>
              )}
            </div>
            {asking && (
              <Confirm
                look={on ? 'warn' : 'go'}
                title={
                  on
                    ? `Switch previews of ${app.name} off?`
                    : `Give pull requests of ${app.name} a preview?`
                }
                action={on ? 'Switch off' : 'Switch on'}
                pending={change.isPending}
                error={change.error}
                onConfirm={() => change.mutate({ ...here, body: { on: !on } })}
                close={close}
              >
                {on ? (
                  <p>
                    All open previews are removed, with what they saved. Undo does not bring them
                    back: each comes again with the next push to its pull request.
                  </p>
                ) : (
                  <>
                    <p>
                      Everyone who can push to the repository can then run code with the env vars
                      {app.kind === 'app' && !data && ' and config files'} of this {thing}.
                      {!data && ` ${liveData(app)}`}
                    </p>
                    <p className="text-muted">
                      {!data &&
                        app.kind === 'app' &&
                        'To prevent it, choose a copy of the database below first. '}
                      Pull requests from other repositories get none of that, and wait for your
                      approval.
                    </p>
                  </>
                )}
              </Confirm>
            )}
          </Panel>
        )}
      </Load>
    </section>
  )
}

/** Whether branches without a pull request get previews too, which ones, and how many. */
function OfBranches({ app, project }: { app: Service; project: Project }) {
  const refresh = useRefresh()
  const mayChange = useMay(app, project)('services.update')
  const [open, setOpen] = useState(false)
  const [removing, setRemoving] = useState(false)
  const here = { params: { path: { id: app.id } } }
  const settings = api.useQuery('get', '/services/{id}/previews/settings', here)
  const change = api.useMutation('patch', '/services/{id}/previews/settings', {
    onSuccess: async (answer, { body }) => {
      setOpen(false)
      setRemoving(false)
      const now = body.branches?.on ? 'saved' : 'switched off'
      offerUndo(`Previews of branches of ${app.name} were ${now}.`, answer)
      await refresh()
    },
  })
  const close = () => {
    setOpen(false)
    setRemoving(false)
    change.reset()
  }

  return (
    <section aria-labelledby="previews-branches" className="flex flex-col gap-3">
      <h2 id="previews-branches" className="font-medium">
        Previews of branches
      </h2>
      <Load query={settings}>
        {({ branches, data }) => {
          const { names = [], most } = branches
          const save = (event: FormEvent<HTMLFormElement>) => {
            event.preventDefault()
            const form = new FormData(event.currentTarget)
            const body = {
              branches: {
                on: true,
                names: linesOf(String(form.get('names'))),
                most: Number(form.get('most')),
              },
            }
            change.mutate({ ...here, body })
          }
          return (
            <Panel>
              <div className="flex flex-col items-start gap-3">
                <p className="wrap-anywhere">
                  <strong className="font-medium">{branches.on ? 'On' : 'Off'}: </strong>
                  {!branches.on &&
                    `a branch without a pull request gets no copy of this ${thingOf(app)}.`}
                  {branches.on && names.length === 0 && 'every branch gets its own copy, '}
                  {branches.on && names.length > 0 && (
                    <>
                      branches with these names get their own copy:{' '}
                      <span className="font-mono">{names.join(', ')}</span>,{' '}
                    </>
                  )}
                  {branches.on && `at most ${most} at once.`}
                </p>
                <ul className="list-disc pl-5 text-muted">
                  <li>
                    The next push to a branch makes the copy. Deleting the branch at your Git host
                    removes it.
                  </li>
                  <li>The branch that the {thingOf(app)} itself follows gets none.</li>
                  <li>When the branch gets a pull request, that one takes over the copy.</li>
                </ul>
                {mayChange && !open && (branches.on || canHear(app.source)) && (
                  <span className="flex flex-wrap gap-2">
                    <Button look="plain" onClick={() => setOpen(true)}>
                      {branches.on ? 'Change which branches' : 'Choose branches'}
                    </Button>
                    {branches.on && (
                      <Button look="plain" onClick={() => setRemoving(true)}>
                        Switch branches off
                      </Button>
                    )}
                  </span>
                )}
                {open && (
                  <form onSubmit={save} className="flex w-full max-w-120 flex-col gap-4">
                    <TextArea
                      label="Branch names"
                      name="names"
                      rows={3}
                      defaultValue={names.join('\n')}
                      placeholder={'feature/*\nfix/*'}
                      hint="One in each line. * is any text and ? is one character. Empty means every branch. Open previews that no longer fit are removed."
                      error={change.error}
                    />
                    <Select label="Most at once" name="most" defaultValue={most}>
                      {Array.from({ length: MOST }, (_, index) => (
                        <option key={index}>{index + 1}</option>
                      ))}
                    </Select>
                    {!branches.on && (
                      <p className="text-muted">
                        Everyone who can push to the repository can then run code with the env vars
                        of this {thingOf(app)}.{!data && ` ${liveData(app)}`}
                      </p>
                    )}
                    <Problem error={change.error} fields={['names']} />
                    <span className="flex flex-wrap gap-2">
                      <Button type="submit" disabled={change.isPending}>
                        {branches.on ? 'Save' : 'Switch on'}
                      </Button>
                      <Button look="plain" onClick={close}>
                        Cancel
                      </Button>
                    </span>
                  </form>
                )}
              </div>
              {removing && (
                <Confirm
                  look="warn"
                  title={`Switch previews of branches of ${app.name} off?`}
                  action="Switch off"
                  pending={change.isPending}
                  error={change.error}
                  onConfirm={() =>
                    change.mutate({ ...here, body: { branches: { ...branches, on: false } } })
                  }
                  close={close}
                >
                  <p>
                    All open previews of branches are removed, with what they saved. Undo does not
                    bring them back: each comes again with the next push to its branch.
                  </p>
                </Confirm>
              )}
            </Panel>
          )
        }}
      </Load>
    </section>
  )
}

/** Pull requests that got nothing although previews are on. Nobody would know why otherwise. */
function Refused({ app }: { app: Service }) {
  const settings = api.useQuery(
    'get',
    '/services/{id}/previews/settings',
    { params: { path: { id: app.id } } },
    { refetchInterval: 10_000 },
  )
  const refused = settings.data?.refused ?? []
  if (refused.length === 0) return null
  return (
    <section aria-labelledby="previews-refused" className="flex flex-col gap-3">
      <h2 id="previews-refused" className="font-medium">
        Without a preview
      </h2>
      <Panel>
        <ul className="flex flex-col gap-3">
          {refused.map(({ pull_request, branch, title, reason, at }) => (
            <li key={pull_request ?? branch} className="wrap-anywhere">
              <span className="font-medium">{branch ?? `#${pull_request} ${title}`}</span>
              <p className="text-failed">{reason}</p>
              <p className="text-muted">
                Last tried {ago(at, settings.dataUpdatedAt)}.
                {!branch && ' Its next push tries again.'}
              </p>
            </li>
          ))}
        </ul>
      </Panel>
    </section>
  )
}

function List({ app, project }: { app: Service; project: Project }) {
  // There are never more open ones than fit on one page.
  const previews = api.useQuery(
    'get',
    '/services/{id}/previews',
    { params: { path: { id: app.id }, query: { open: true, limit: 100 } } },
    { refetchInterval: 5_000 },
  )
  const may = useMay(app, project)
  const mayMake = may('services.create') && may('deploys.create')
  const [making, setMaking] = useState(false)
  return (
    <section aria-labelledby="previews-open" className="flex flex-col gap-3">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h2 id="previews-open" className="font-medium">
          Open previews
        </h2>
        {mayMake && (canHear(app.source) || ofImage(app.source)) && (
          <Button look="plain" onClick={() => setMaking(true)}>
            Make a preview
          </Button>
        )}
      </div>
      {making && !ofImage(app.source) && <Make app={app} close={() => setMaking(false)} />}
      {making && ofImage(app.source) && <MakeOfImage app={app} close={() => setMaking(false)} />}
      <Load query={previews}>
        {({ items }) =>
          items.length === 0 ? (
            <Empty>There are no open previews.</Empty>
          ) : (
            <ul className="divide-y divide-line rounded-md border border-line bg-panel contain-inline-size">
              {items.map((preview) => (
                <Row
                  key={preview.id}
                  preview={preview}
                  of={app.kind}
                  projectId={project.id}
                  mayApprove={may('services.update')}
                  mayRemove={may('services.delete')}
                />
              ))}
            </ul>
          )
        }
      </Load>
    </section>
  )
}

/** Asks for the preview of one branch, also while previews are off. */
function Make({ app, close }: { app: Service; close: () => void }) {
  const refresh = useRefresh()
  const make = api.useMutation('post', '/services/{id}/previews', {
    onSuccess: async (answer, { body }) => {
      offerUndo(`The preview of ${body.branch} is on its way.`, answer)
      await refresh()
      close()
    },
  })
  return (
    <Window title="Make a preview of a branch" close={close}>
      <form
        className="flex flex-col gap-5"
        onSubmit={(event) => {
          event.preventDefault()
          const branch = String(new FormData(event.currentTarget).get('branch')).trim()
          make.mutate({ params: { path: { id: app.id } }, body: { branch } })
        }}
      >
        <Field
          label="Branch"
          name="branch"
          required
          ref={focus}
          autoComplete="off"
          autoCapitalize="none"
          spellCheck={false}
          placeholder="feature/search"
          hint="The preview follows each push until the branch is deleted or you remove it."
          error={make.error}
        />
        <p className="text-muted">
          The branch runs with the env vars of this {thingOf(app)}. {liveData(app)}
        </p>
        <Problem error={make.error} fields={['branch']} />
        <div className="flex justify-end gap-2">
          <Button look="quiet" onClick={close}>
            Cancel
          </Button>
          <Button type="submit" disabled={make.isPending}>
            Make it
          </Button>
        </div>
      </form>
    </Window>
  )
}

/** Asks for the preview of an image that a CI job already pushed. */
function MakeOfImage({ app, close }: { app: Service; close: () => void }) {
  const refresh = useRefresh()
  const make = api.useMutation('post', '/services/{id}/previews', {
    onSuccess: async (answer, { body }) => {
      offerUndo(`The preview of pull request ${body.pull_request} is on its way.`, answer)
      await refresh()
      close()
    },
  })
  return (
    <Window title="Make a preview of an image" close={close}>
      <form
        className="flex flex-col gap-5"
        onSubmit={(event) => {
          event.preventDefault()
          const form = new FormData(event.currentTarget)
          const body = {
            tag: String(form.get('tag')).trim(),
            pull_request: Number(form.get('pull_request')),
          }
          make.mutate({ params: { path: { id: app.id } }, body })
        }}
      >
        <Field
          label="Tag of the image"
          name="tag"
          required
          ref={focus}
          autoComplete="off"
          autoCapitalize="none"
          spellCheck={false}
          placeholder="pr-12"
          hint="Push the image first. It is the image of this app with another tag."
          error={make.error}
        />
        <Field
          label="Number of the pull request"
          name="pull_request"
          type="number"
          min={1}
          required
          hint="It gives the preview its name and address. The same number again updates the preview."
          error={make.error}
        />
        <p className="text-muted">
          The image runs with the env vars of this app. {liveData(app)} The preview is removed after
          14 days if nobody asks for it again.
        </p>
        <Problem error={make.error} fields={['tag', 'pull_request']} />
        <div className="flex justify-end gap-2">
          <Button look="quiet" onClick={close}>
            Cancel
          </Button>
          <Button type="submit" disabled={make.isPending}>
            Make it
          </Button>
        </div>
      </form>
    </Window>
  )
}

type RowProps = {
  preview: Preview
  /** The kind of what it is a copy of. */
  of: Service['kind']
  projectId: string
  mayApprove: boolean
  mayRemove: boolean
}

function Row({ preview, of, projectId, mayApprove, mayRemove }: RowProps) {
  // Kept as it was when the question opened. The list is read again all the time, and a person
  // must not say yes to a commit that arrived after they looked.
  const [approving, setApproving] = useState<Preview>()
  const [removing, setRemoving] = useState(false)
  const newest = api.useQuery(
    'get',
    '/deploys',
    { params: { query: { service_id: preview.copy_id, limit: 1 } } },
    { refetchInterval: ({ state }) => (state.data?.items.some(isRunning) ? 2_000 : 10_000) },
  ).data?.items[0]
  const state = stateOf(preview, newest)
  const name = nameOf(preview)
  const facts = [originOf(preview), !isBranch(preview) && preview.branch, endOf(preview)]
    .filter(Boolean)
    .join(' · ')

  return (
    <li className="flex flex-col gap-2 px-4 py-3">
      <div className="flex flex-wrap items-start gap-x-4 gap-y-2">
        <div className="flex min-w-0 flex-col gap-1">
          <h3 className="wrap-anywhere">
            <Link
              to={
                of === 'compose'
                  ? `/compose/${preview.copy_id}`
                  : `/projects/${projectId}/apps/${preview.copy_id}`
              }
              className="font-medium hover:underline"
            >
              {isBranch(preview) ? preview.branch : `#${preview.pull_request} ${preview.title}`}
            </Link>
          </h3>
          <p className="text-muted wrap-anywhere">
            {facts || preview.title || 'Branch'}
            {preview.commit_sha && (
              <>
                {' Â· '}
                <CommitId of={preview} />
              </>
            )}
          </p>
          {urlsOf(preview).map((url) => (
            <a
              key={url}
              href={url}
              target="_blank"
              rel="noreferrer"
              className="self-start underline wrap-anywhere"
            >
              {url}
            </a>
          ))}
        </div>
        <span className="ml-auto flex flex-wrap items-center gap-2">
          <span className={`rounded-sm px-2 py-0.5 ${LOOKS[state.look]}`}>{state.word}</span>
          {preview.needs_approval && mayApprove && (
            <Button
              look="go-soft"
              aria-label={`Approve ${name}`}
              onClick={() => setApproving(preview)}
            >
              Approve
            </Button>
          )}
          {mayRemove && (
            <Button
              look="danger-soft"
              aria-label={`Remove the preview of ${name}`}
              onClick={() => setRemoving(true)}
            >
              Remove
            </Button>
          )}
        </span>
      </div>
      {preview.needs_approval && (
        <p className="text-muted">
          This code comes from another repository, so nothing of this commit is built until a person
          approves it.
          {preview.url && ' The address still shows an earlier commit.'}
        </p>
      )}
      {preview.data?.state === 'waiting' && (
        <p className="text-muted">
          Its copy of the database is being made. The preview is built when that is ready.
        </p>
      )}
      {preview.data?.state === 'failed' && (
        <div className="flex flex-wrap items-center gap-x-4 gap-y-2">
          <p className="text-failed wrap-anywhere">
            It got no data, so it does not run. {preview.data.reason}
          </p>
          {mayApprove && <Retry preview={preview} />}
        </div>
      )}
      {!preview.url && newest?.live && (
        <p className="text-muted">
          It has no address, because it has no web page, runs on another server, or this install has
          no domain for apps.
        </p>
      )}
      {approving && <Approve preview={approving} close={() => setApproving(undefined)} />}
      {removing && <Remove preview={preview} close={() => setRemoving(false)} />}
    </li>
  )
}

function Approve({ preview, close }: { preview: Preview; close: () => void }) {
  const refresh = useRefresh()
  const approve = api.useMutation('post', '/previews/{id}/approve', {
    onSuccess: async () => {
      close()
      await refresh()
    },
    // Such as a newer commit, which the list then shows.
    onError: refresh,
  })
  return (
    <Confirm
      look="warn"
      title={`Run the code of ${nameOf(preview)} on your server?`}
      action="Approve and build"
      pending={approve.isPending}
      error={approve.error}
      onConfirm={() =>
        approve.mutate({
          params: { path: { id: preview.id } },
          body: { commit_sha: preview.commit_sha },
        })
      }
      close={close}
    >
      <p className="rounded-sm bg-failed-bg px-3 py-2 text-failed">
        This is a stranger's code. It can misuse your server, for example to attack others or to
        look for holes. Read all changes at your Git host first, also the ones to the build.
      </p>
      <dl className="grid grid-cols-[auto_1fr] gap-x-4 gap-y-1">
        <dt className="text-muted">Title</dt>
        <dd className="wrap-anywhere">{preview.title}</dd>
        <dt className="text-muted">Author</dt>
        <dd className="wrap-anywhere">{preview.author ?? 'Not known'}</dd>
        <dt className="text-muted">Repository</dt>
        <dd className="wrap-anywhere">{preview.from_repo ?? 'Not known'}</dd>
        <dt className="text-muted">Commit</dt>
        <dd className="font-mono wrap-anywhere">{preview.commit_sha}</dd>
      </dl>
      <p>
        It gets no env vars of the app. Your approval counts only for this commit, and each new one
        needs another.
      </p>
    </Confirm>
  )
}

function Remove({ preview, close }: { preview: Preview; close: () => void }) {
  const refresh = useRefresh()
  const remove = api.useMutation('post', '/previews/{id}/close', {
    onSuccess: async () => {
      close()
      await refresh()
    },
  })
  return (
    <Confirm
      look="danger"
      title={`Remove the preview of ${nameOf(preview)}?`}
      action="Remove preview"
      pending={remove.isPending}
      error={remove.error}
      onConfirm={() => remove.mutate({ params: { path: { id: preview.id } } })}
      close={close}
    >
      <p>
        Its address stops, and what it saved is deleted. You cannot undo this. The{' '}
        {isBranch(preview) ? 'branch itself stays' : 'pull request itself stays open'}, and the next{' '}
        {preview.tag ? 'call for it' : 'push to it'} makes a new preview.
      </p>
    </Confirm>
  )
}
