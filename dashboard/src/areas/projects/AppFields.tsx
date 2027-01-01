import { useState } from 'react'
import { api } from '../../api/client'
import type { AppSettings, SourceSpec } from '../../api/schema'
import { Field } from '../../ui'
import { Check, Select, TextArea } from '../../ui/fields'
import { Grpc } from './Grpc'
import { FieldGroup } from './parts'
import { PastedBuild } from './PastedDockerfile'
import { PrivateSubmodules } from './PrivateSubmodules'
import { type Reach, ReachChoice, choiceOf } from './Reach'
import { BaseImages } from './RegistryChoice'
import { SaveDatabase } from './SaveDatabase'
import { type SavedApp, UndoOnErrors } from './UndoOnErrors'

/** The names of the fields here, which show their own errors. */
export const SETTINGS = [
  'build',
  'stage',
  'install_command',
  'build_command',
  'output_dir',
  'patch',
  'reach',
  'start_command',
  'before_live_command',
  'before_live_minutes',
  'after_live_command',
  'port',
  'health_path',
  'health_timeout_seconds',
  'memory_mb',
  'cpu_milli',
  'copies',
  'most_copies',
]

/** The same for `GitFields` and `DeployWhen`. */
export const GIT = ['branch', 'root_dir', 'tag_pattern', 'watch_paths']

type Props = {
  settings?: Partial<AppSettings>
  error: unknown
  builds: boolean
  /** From a pasted Dockerfile, so there is no other way to build it. */
  pasted?: boolean
  teamId: string
  /** Only once it is saved. */
  app?: SavedApp
}

/** How an app is built and run. `settingsOf` reads what was written. */
export function AppFields({ settings = {}, error, builds, pasted, teamId, app }: Props) {
  const cores = settings.cpu_milli ? settings.cpu_milli / 1000 : undefined
  const [choice, setChoice] = useState(choiceOf(settings))
  const reach = choice === 'jobs' ? 'nobody' : choice
  const only_jobs = choice === 'jobs'
  return (
    <>
      {builds && (
        <FieldGroup title="Build" about="How the code becomes a version that can run.">
          {pasted ? (
            <PastedBuild settings={settings} error={error} />
          ) : (
            <Build settings={settings} error={error} />
          )}
          <div className="flex flex-col gap-5 @xl:col-span-2">
            <BaseImages teamId={teamId} saved={settings.base_images ?? []} />
            {!pasted && <PrivateSubmodules teamId={teamId} saved={settings.submodules ?? []} />}
          </div>
          {!pasted && (
            <div className="@xl:col-span-2">
              <TextArea
                label="Patch"
                name="patch"
                defaultValue={settings.patch ?? ''}
                hint="The text of a git diff. It changes the code before each build. Do not put secrets in it."
                error={error}
              />
            </div>
          )}
        </FieldGroup>
      )}
      <FieldGroup title="Start" about="What runs, and when a new version may go live.">
        <ReachChoice
          saved={app && choiceOf(settings)}
          value={choice}
          choose={setChoice}
          error={error}
        />
        {only_jobs ? (
          // They mean nothing now, and stay for a later change of mind.
          <>
            <input type="hidden" name="start_command" value={settings.start_command ?? ''} />
            <input type="hidden" name="start_arguments" value={settings.start_arguments ?? ''} />
          </>
        ) : (
          <>
            <Field
              label="Start command"
              name="start_command"
              defaultValue={settings.start_command ?? ''}
              hint={`Empty means the one ${builds ? 'that the build finds' : 'of the image'}. With several commands joined by ; write exec before the last one. Then the app can finish its work when it is stopped.`}
              error={error}
            />
            <Field
              label="Arguments for the image’s own program"
              name="start_arguments"
              defaultValue={settings.start_arguments ?? ''}
              hint="Instead of a start command, such as tunnel run. Also works for images without a shell. Names of env vars such as $PORT are not replaced here."
              error={error}
            />
          </>
        )}
        <Field
          label="Command before going live"
          name="before_live_command"
          defaultValue={settings.before_live_command ?? ''}
          hint="Runs once in each new version, such as database migrations. If it fails, the old version stays. While automatic deploys are paused, new versions stop before it."
          error={error}
        />
        <Field
          label="Minutes the command before going live may take"
          name="before_live_minutes"
          type="number"
          min={1}
          max={1440}
          defaultValue={settings.before_live_minutes ?? ''}
          hint="Empty means 60. At the limit it is stopped, and the old version stays."
          error={error}
        />
        <Field
          label="Command after going live"
          name="after_live_command"
          defaultValue={settings.after_live_command ?? ''}
          hint="Runs once inside each new version after visitors see it, such as to fill a cache. If it fails, the version stays live and the deploy says so. Not when going back."
          error={error}
        />
        {reach === 'nobody' ? (
          <>
            {/* They mean nothing now, and stay for a later change of mind. */}
            <input type="hidden" name="port" value={settings.port ?? ''} />
            <input type="hidden" name="health_path" value={settings.health_path ?? '/'} />
            {settings.https_inside && <input type="hidden" name="https_inside" value="on" />}
            {settings.grpc && <input type="hidden" name="grpc" value="on" />}
          </>
        ) : (
          <>
            <Field
              label="Port"
              name="port"
              type="number"
              min={1}
              max={65535}
              defaultValue={settings.port ?? ''}
              hint="Also given to the app as PORT. Empty means the one of the image, or 8080."
              error={error}
            />
            <Field
              label="Health check path"
              name="health_path"
              required
              defaultValue={settings.health_path ?? '/'}
              hint={
                reach === 'private'
                  ? 'A deploy goes live when this address answers without a server error, or when the port is open and does not speak HTTP.'
                  : 'A deploy goes live when this address answers without a server error.'
              }
              error={error}
            />
            <div className="@xl:col-span-2">
              <Grpc settings={settings} />
            </div>
          </>
        )}
        {only_jobs ? (
          <input
            type="hidden"
            name="health_timeout_seconds"
            value={settings.health_timeout_seconds ?? 60}
          />
        ) : (
          <Field
            label={
              reach === 'nobody'
                ? 'Seconds to wait until it keeps running'
                : 'Seconds to wait for the health check'
            }
            name="health_timeout_seconds"
            type="number"
            required
            min={1}
            max={3600}
            defaultValue={settings.health_timeout_seconds ?? 60}
            error={error}
          />
        )}
        <div className="@xl:col-span-2">
          <SaveDatabase settings={settings} />
        </div>
        <div className="@xl:col-span-2">
          <Check
            label="Build only the newest push"
            name="newest_build_only"
            defaultChecked={settings.newest_build_only ?? false}
            hint="A new push stops a build that an older push started. If you push more often than a build takes, no version goes live until you pause."
          />
        </div>
        {only_jobs ? (
          settings.stop_first && <input type="hidden" name="stop_first" value="on" />
        ) : (
          <div className="@xl:col-span-2">
            <Check
              label="Stop the old version first"
              name="stop_first"
              defaultChecked={settings.stop_first ?? false}
              hint="For an app that locks its data folder, or that may run only once, such as a chat bot. It is offline until the new version works. If that one fails, the old version starts again."
            />
          </div>
        )}
        {reach !== 'nobody' && (
          <div className="@xl:col-span-2">
            <Check
              label="The app speaks only HTTPS inside"
              name="https_inside"
              defaultChecked={settings.https_inside ?? false}
              hint="For a program that refuses plain HTTP at its port. Its own certificate is not checked. Works with one copy of the app."
            />
          </div>
        )}
        {reach === 'public' ? (
          <div className="@xl:col-span-2">
            <UndoOnErrors settings={settings} app={app} />
          </div>
        ) : (
          // It counts the errors that visitors get, and there are none.
          settings.undo_on_errors && <input type="hidden" name="undo_on_errors" value="on" />
        )}
      </FieldGroup>
      <FieldGroup title="Limits" about="So that one app cannot take the whole server.">
        <Field
          label="Memory in MB"
          name="memory_mb"
          type="number"
          required
          min={16}
          defaultValue={settings.memory_mb ?? 512}
          hint={only_jobs ? 'Each job may use this much.' : 'An app that uses more is restarted.'}
          error={error}
        />
        <Field
          label="Processor cores"
          name="cpu_milli"
          type="number"
          min={0.01}
          step="any"
          defaultValue={cores ?? ''}
          hint="Such as 0.5. Empty means no limit."
          error={error}
        />
        {/* Without its fields, the number of copies stays as it is. */}
        {!only_jobs && <Copies settings={settings} reach={reach} error={error} app={app} />}
      </FieldGroup>
    </>
  )
}

const SHARED: { [reach in Reach]: string } = {
  public: 'Visitors are shared between them.',
  private: 'The other apps are shared between them.',
  nobody: 'All of them do the same work, which suits a queue that gives each task to one of them.',
}

type CopiesProps = { settings: Partial<AppSettings>; reach: Reach; error: unknown; app?: SavedApp }

function Copies({ settings, reach, error, app }: CopiesProps) {
  const [copies, setCopies] = useState(String(settings.copies ?? 1))
  const [most, setMost] = useState(String(settings.most_copies ?? ''))
  return (
    <>
      <div className="flex flex-col gap-2">
        <Field
          label="Copies"
          name="copies"
          type="number"
          required
          min={1}
          max={10}
          value={copies}
          onChange={(event) => setCopies(event.target.value)}
          hint={`How many run side by side on each server. ${SHARED[reach]} Each may use the whole memory and processor limit.`}
          error={error}
        />
        {(Number(copies) > 1 || Number(most) > 1) && (
          <p className="text-sm text-muted">
            {reach === 'nobody'
              ? 'Each copy has its own memory and files. A chat bot needs one copy, or it answers twice.'
              : 'Each copy has its own memory and files. Keep sign-ins in a database and uploads in S3 storage, or visitors lose them when another copy answers.'}
          </p>
        )}
      </div>
      <div className="flex flex-col gap-2">
        <Field
          label="Most copies when busy"
          name="most_copies"
          type="number"
          min={1}
          max={10}
          value={most}
          onChange={(event) => setMost(event.target.value)}
          hint="Podnest starts more copies while they use over 70% of their processor limit, or of one core without a limit. After some quiet minutes they go again. All count for the team's limits. Empty means always the same number."
          error={error}
        />
        {settings.most_copies && app && <CopiesNow id={app.id} />}
      </div>
    </>
  )
}

function CopiesNow({ id }: { id: string }) {
  const params = { path: { id } }
  const { data } = api.useQuery(
    'get',
    '/services/{id}/copies-now',
    { params },
    { refetchInterval: 15_000 },
  )
  if (!data?.copies) return null
  return (
    <p className="text-sm text-muted">
      {data.copies === 1 ? '1 copy runs' : `${data.copies} copies run`} now. {data.problem}
    </p>
  )
}

function Build({ settings, error }: { settings: Partial<AppSettings>; error: unknown }) {
  const build = settings.build ?? { method: 'auto' }
  const [method, setMethod] = useState<string>(build.method)
  const path = 'path' in build ? build.path : 'dir' in build ? build.dir : ''
  return (
    <>
      <Select
        label="How to build"
        name="method"
        value={method}
        onChange={(event) => setMethod(event.target.value)}
      >
        <option value="auto">Find out by itself</option>
        <option value="dockerfile">Dockerfile</option>
        <option value="railpack">Railpack</option>
        <option value="nixpacks">Nixpacks</option>
        <option value="heroku">Heroku buildpacks</option>
        <option value="paketo">Paketo buildpacks</option>
        <option value="static">Finished files, without a build</option>
      </Select>
      {method === 'dockerfile' && (
        <>
          <Field
            key="dockerfile"
            label="Path of the Dockerfile"
            name="build"
            required
            defaultValue={(build.method === method && path) || 'Dockerfile'}
            error={error}
          />
          <Field
            label="Stage"
            name="stage"
            autoCapitalize="none"
            defaultValue={(build.method === 'dockerfile' && build.stage) || ''}
            hint="Stops at this stage of the Dockerfile, the name after AS. Empty means the last one."
            error={error}
          />
        </>
      )}
      {['auto', 'dockerfile'].includes(method) && (
        <Check
          name="keep_git"
          defaultChecked={settings.keep_git ?? false}
          label="Keep the Git folder for the build"
          hint="Only with a Dockerfile, such as for git rev-parse HEAD. It holds one commit and no history. Do not copy it into a folder that visitors can see."
        />
      )}
      {method === 'static' && (
        <>
          <Field
            key="static"
            label="Folder with the files"
            name="build"
            required
            defaultValue={(build.method === method && path) || 'dist'}
            error={error}
          />
          <Check
            name="single_page"
            defaultChecked={build.method === 'static' && (build.single_page ?? false)}
            label="Single-page app"
            hint="Pages without a file of their own, such as /about, open index.html instead of an error."
          />
        </>
      )}
      {['auto', 'railpack', 'nixpacks'].includes(method) && (
        <>
          <Field
            label="Install command"
            name="install_command"
            autoCapitalize="none"
            defaultValue={settings.install_command ?? ''}
            hint="Such as npm ci. Empty means the one that the build finds. Not used with a Dockerfile."
            error={error}
          />
          <Field
            label="Build command"
            name="build_command"
            autoCapitalize="none"
            defaultValue={settings.build_command ?? ''}
            hint="Such as npm run build. Empty means the one that the build finds. Not used with a Dockerfile."
            error={error}
          />
          <Field
            label="Output folder"
            name="output_dir"
            autoCapitalize="none"
            defaultValue={settings.output_dir ?? ''}
            hint="Only for a website, such as dist. Podnest then serves the files in it, and no program runs."
            error={error}
          />
        </>
      )}
    </>
  )
}

type GitProps = {
  source?: SourceSpec
  error: unknown
  branches?: string[]
  noun?: 'app' | 'project'
}

export function GitFields({ source, error, branches = [], noun = 'app' }: GitProps) {
  return (
    <>
      <Field
        label="Branch"
        name="branch"
        suggestions={branches}
        autoCapitalize="none"
        defaultValue={source?.branch ?? ''}
        hint="Empty means the main branch of the repository."
        error={error}
      />
      <Field
        label={`Folder of the ${noun}`}
        name="root_dir"
        autoCapitalize="none"
        defaultValue={source?.root_dir ?? ''}
        hint={`For a repository with several ${noun}s, such as ${noun}s/web.${noun === 'app' ? ' The build gets only this folder.' : ''}`}
        error={error}
      />
    </>
  )
}

/** What of a repository deploys the app by itself. Without `byHand`, "nothing" is no choice. */
export function DeployWhen(props: { source: SourceSpec; byHand?: boolean; error: unknown }) {
  const { source, byHand, error } = props
  const [on, setOn] = useState(byHand ? 'hand' : source.tag_pattern ? 'tag' : 'push')
  return (
    <>
      <Select
        label="Deploy when someone pushes"
        name="deploy_on"
        value={on}
        onChange={(event) => setOn(event.target.value)}
        hint={
          on === 'hand'
            ? 'Only “Deploy” in Podnest, the API and deploy hooks start one. Previews go on.'
            : `Needs a connection to the Git host, with its messages switched on, or the choice under “Without a webhook”.${on === 'push' ? ' A commit with [skip ci], [no ci] or [skip deploy] in its message is not deployed.' : ''}`
        }
      >
        <option value="push">New commits on the branch</option>
        <option value="tag">A new tag</option>
        {byHand !== undefined && <option value="hand">Nothing, only when I press Deploy</option>}
      </Select>
      {on === 'hand' ? null : on === 'tag' ? (
        <Field
          label="Tags that deploy"
          name="tag_pattern"
          required
          autoCapitalize="none"
          defaultValue={source.tag_pattern ?? 'v*'}
          hint="A * stands for any text. The highest version deploys. If you set a branch, only tags on it count."
          error={error}
        />
      ) : (
        <TextArea
          label="Only if one of these changed"
          name="watch_paths"
          defaultValue={(source.watch_paths ?? []).join('\n')}
          hint="One folder or file on each line, from the top of the repository, such as apps/web. A ! in front leaves one out. Empty means every push deploys."
          error={error}
        />
      )}
    </>
  )
}
