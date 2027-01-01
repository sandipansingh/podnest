import type { Page } from '@playwright/test'
import { expect, setUp, test } from './podnest.ts'

/** An app made through the real API. */
async function openJobs(page: Page, url: string) {
  const post = async (path: string, data: unknown) => {
    const answer = await page.request.post(`${url}/api/v1${path}`, {
      data,
      headers: { Origin: url },
    })
    expect(answer.ok(), await answer.text()).toBe(true)
    return (await answer.json()) as { id: string }
  }
  const get = async (path: string) => (await page.request.get(`${url}/api/v1${path}`)).json()
  const me = await get('/me')
  const project = await post('/projects', { team_id: me.teams[0].id, name: 'Shop' })
  const environments = await get(`/environments?project_id=${project.id}`)
  const environment_id = environments.items[0].id
  const app = await post('/services', { environment_id, kind: 'app', name: 'Web' })
  await page.goto(`${url}/projects/${project.id}/apps/${app.id}/scheduled-jobs`)
  return app.id
}

test('a scheduled job is made, changed, started, deleted and brought back', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  await openJobs(page, podnest.url)
  await expect(page.getByText('This app has no scheduled jobs yet.')).toBeVisible()
  await page.getByRole('button', { name: 'Add job' }).click()
  await page.getByLabel('Name').fill('Send mails')
  await page.getByRole('textbox', { name: 'Command' }).fill('npm run mails')
  await page.getByLabel('Schedule').fill('every day')
  await page.getByRole('button', { name: 'Add job' }).click()
  await expect(page.getByLabel('Schedule')).toHaveAttribute('aria-invalid', 'true')
  await page.getByLabel('Schedule').fill('0 3 * * *')
  await page.getByRole('button', { name: 'Add job' }).click()
  await expect(page.getByRole('heading', { name: 'Send mails' })).toBeVisible()
  await expect(page.getByText('Next: ')).toBeVisible()

  // `engine` does not run here, so the run stays in the queue.
  await page.getByRole('button', { name: 'Run Send mails now' }).click()
  const runs = page.getByRole('region', { name: 'Runs of Send mails' })
  await expect(runs.getByText('Waiting')).toBeVisible()
  await expect(runs.getByText('Started by a person')).toBeVisible()
  await page.getByRole('button', { name: 'Run Send mails now' }).click()
  await expect(page.getByRole('alert')).toContainText('running already')
  await runs.getByRole('button', { name: 'Stop this run of Send mails' }).click()
  await page.getByRole('dialog').getByRole('button', { name: 'Stop run' }).click()
  await expect(runs.getByText('Stopped', { exact: true })).toBeVisible()
  await expect(runs.getByText('It was stopped by a person.')).toBeVisible()

  await page.getByRole('button', { name: 'Change Send mails' }).click()
  await page.getByLabel('Switched on').uncheck()
  await page.getByLabel('User (optional)').fill('www-data')
  await page.getByLabel('Run in a fresh copy').check()
  await page.getByRole('button', { name: 'Save' }).click()
  await expect(page.getByText('As www-data · ')).toBeVisible()
  await expect(page.getByText('In a fresh copy · ')).toBeVisible()
  await expect(page.getByText('Switched off')).toBeVisible()

  await page.getByRole('button', { name: 'Delete Send mails' }).click()
  await page.getByRole('dialog').getByRole('button', { name: 'Delete job' }).click()
  await expect(page.getByText('This app has no scheduled jobs yet.')).toBeVisible()
  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(page.getByRole('heading', { name: 'Send mails' })).toBeVisible()
})

test('the runs of a job show how they ended and what they wrote', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const run = { id: 'run_1', reason: 'schedule', due_at: 1_800_000_000_000, message: null }
  // Only `engine` can finish a run, so its answer is played here.
  await page.route('**/api/v1/services/*/crons/*/runs**', (route) =>
    route.fulfill({
      json: {
        items: [
          {
            ...run,
            state: 'failed',
            started_at: 1_800_000_000_000,
            finished_at: 1_800_000_065_000,
            exit_code: 2,
            message: 'The command ended with code 2.',
            output: 'no mail server <b>***</b>',
          },
        ],
        next: null,
      },
    }),
  )
  const app = await openJobs(page, podnest.url)
  const made = await page.request.post(`${podnest.url}/api/v1/services/${app}/crons`, {
    data: { name: 'Mails', schedule: '0 3 * * *', command: 'npm run mails' },
    headers: { Origin: podnest.url },
  })
  expect(made.ok()).toBe(true)
  await page.reload()
  await page.getByRole('button', { name: 'Runs of Mails' }).click()
  const runs = page.getByRole('region', { name: 'Runs of Mails' })
  await expect(runs.getByText('Failed')).toBeVisible()
  await expect(runs.getByText('On time · 1 min 5 s')).toBeVisible()
  await expect(runs.getByText('The command ended with code 2.')).toBeVisible()
  await runs.getByText('Output').click()
  await expect(runs.getByText('no mail server <b>***</b>')).toBeVisible()
})

test('an owner lets a command run on the server itself', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await openJobs(page, podnest.url)
  await page.getByRole('link', { name: 'Scheduled jobs of the server' }).click()
  await expect(page.getByText('This server has no scheduled jobs yet.')).toBeVisible()
  const parts = page.getByRole('navigation', { name: 'Parts of the server' })
  await expect(parts.getByRole('link', { name: 'Scheduled jobs' })).toHaveAttribute(
    'aria-current',
    'page',
  )
  await page.getByRole('button', { name: 'Add job' }).click()
  await expect(page.getByText('Runs as root on the server itself')).toBeVisible()
  await page.getByLabel('Name').fill('Clean up')
  await page.getByRole('textbox', { name: 'Command' }).fill('journalctl --vacuum-time=30d')
  await page.getByRole('button', { name: 'Add job' }).click()
  await page.getByRole('button', { name: 'Run Clean up now' }).click()
  const runs = page.getByRole('region', { name: 'Runs of Clean up' })
  await expect(runs.getByText('Waiting')).toBeVisible()
})

test('all scheduled jobs stand on one page, and each leads to its own', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  const app = await openJobs(page, podnest.url)
  const add = async (place: string, name: string, schedule: string) => {
    const made = await page.request.post(`${podnest.url}/api/v1/${place}/crons`, {
      data: { name, schedule, command: 'true' },
      headers: { Origin: podnest.url },
    })
    expect(made.ok(), await made.text()).toBe(true)
  }
  const servers = await (await page.request.get(`${podnest.url}/api/v1/servers`)).json()
  await add(`services/${app}`, 'Once a year', '0 3 1 1 *')
  await add(`servers/${servers.items[0].id}`, 'Every minute', '* * * * *')

  await page.goto(`${podnest.url}/scheduled-jobs`)
  const rows = page.getByRole('table', { name: 'Scheduled jobs' }).getByRole('row')
  await expect(rows).toHaveCount(3)
  await expect(rows.nth(1)).toContainText('Every minute')
  await expect(rows.nth(2)).toContainText('Shop / ')
  await page.getByLabel('Find a job').fill('year')
  await expect(rows).toHaveCount(2)
  await page.getByRole('link', { name: 'Once a year' }).click()
  await expect(page).toHaveURL(new RegExp(`/apps/${app}/scheduled-jobs$`))
  await expect(page.getByRole('button', { name: 'Run Once a year now' })).toBeVisible()
})
