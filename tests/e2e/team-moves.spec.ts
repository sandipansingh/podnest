import type { Page } from '@playwright/test'
import { expect, openSettings, setUp, test } from './podnest.ts'

const title = (page: Page, name: string) => page.getByRole('heading', { name, level: 1 })

async function newProject(page: Page, name: string) {
  await page.getByRole('button', { name: 'New project' }).click()
  await page.getByLabel('Name', { exact: true }).fill(name)
  await page.getByRole('button', { name: 'Create project' }).click()
  await expect(title(page, name)).toBeVisible()
}

async function newTeam(page: Page, name: string) {
  await openSettings(page, 'Teams')
  await page.getByRole('button', { name: 'New team' }).click()
  await page.getByLabel('Name', { exact: true }).fill(name)
  await page.getByRole('button', { name: 'Create team' }).click()
  await expect(title(page, name)).toBeVisible()
}

const openProjectSettings = (page: Page) =>
  page
    .getByRole('navigation', { name: 'Parts' })
    .getByRole('link', { name: 'Settings', exact: true })
    .click()

/** A picture for a person, if one is wanted. */
async function picture(page: Page, name: string) {
  if (!process.env.SHOTS) return
  await page.waitForTimeout(500)
  await page.screenshot({ path: `${process.env.SHOTS}/${name}.png` })
}

test('a project goes to another team, and comes back', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await newProject(page, 'Shop')
  await openProjectSettings(page)
  // With one team there is nowhere to go.
  await expect(page.getByRole('button', { name: 'Delete project' })).toBeVisible()
  await expect(page.getByRole('button', { name: 'Move project' })).toBeHidden()

  await newTeam(page, 'Bakery')
  await page.goto(podnest.url)
  await page.getByRole('link', { name: 'Shop', exact: true }).click()
  await openProjectSettings(page)
  await page.getByRole('button', { name: 'Move project' }).click()
  const form = page.getByRole('dialog', { name: 'Move Shop to another team' })
  await expect(form.getByLabel('Team')).toBeFocused()
  await expect(form.getByText('Ready to move')).toBeVisible()
  await expect(form).toContainText('Undo moves the project back')
  await expect(form.getByRole('button', { name: 'Move project' })).toBeEnabled()
  await picture(page, 'ready')
  await form.getByRole('button', { name: 'Move project' }).click()
  await expect(form).toBeHidden()
  await expect(page.getByText('Shop now belongs to Bakery.')).toBeVisible()
  await expect(title(page, 'Shop')).toBeVisible()

  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(page.getByRole('button', { name: 'Undo' })).toBeHidden()
  await page.getByRole('button', { name: 'Move project' }).click()
  await expect(form.getByLabel('Team')).toContainText('Bakery')
})

test('the list says what to change and what is cleaned up first', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await newProject(page, 'Shop')
  await newTeam(page, 'Bakery')
  await page.goto(podnest.url)
  await page.getByRole('link', { name: 'Shop', exact: true }).click()
  await openProjectSettings(page)

  // The rest needs containers. The tests in Rust go through it with real ones.
  const look = {
    blockers: ['"web" is on the server "box", which the new team cannot use. Move it first.'],
    prepare: { versions: 2, networks: 1 } as { versions: number; networks: number } | null,
    preparing: false,
    problem: null as string | null,
    stays: ['3 backups stay with the old team, in the backup place "bucket".'],
    warnings: ['Undo moves the project back, but not what it lost on the way.'],
  }
  await page.route('**/projects/*/team-move?*', (route) => route.fulfill({ json: look }))
  const web = { id: 'svc_web', kind: 'app', name: 'web' }
  await page.route('**/services?*', (route) => route.fulfill({ json: { items: [web] } }))
  await page.route('**/projects/*/team-move/prepare', (route) => {
    look.preparing = true
    return route.fulfill({ json: { id: 'prj_1', audit_event_id: 'aud_1', undo: false } })
  })
  await page.getByRole('button', { name: 'Move project' }).click()
  const form = page.getByRole('dialog', { name: 'Move Shop to another team' })
  await expect(form).toContainText('Change this first')
  const link = form.getByRole('link', { name: 'web', exact: true })
  // The list of apps is read again every 10 seconds.
  await expect(link).toHaveAttribute('href', /\/projects\/.+\/apps\/svc_web\/settings$/, {
    timeout: 15_000,
  })
  await expect(form.getByRole('button', { name: 'Move project' })).toBeDisabled()
  await picture(page, 'blocked')

  // It looks again by itself.
  look.blockers = []
  await expect(form).toContainText('2 earlier versions are removed')
  await picture(page, 'clean-up')
  await form.getByRole('button', { name: 'Remove and clean up' }).click()
  await expect(form.getByRole('button', { name: 'Cleaning up' })).toBeDisabled()
  look.preparing = false
  look.problem = 'The server "box" does not answer.'
  await expect(form).toContainText('The last clean-up failed')
  await form.getByRole('button', { name: 'Remove and clean up' }).click()
  look.preparing = false
  look.problem = null
  look.prepare = null
  await expect(form.getByText('Ready to move')).toBeVisible()
  await expect(form.getByRole('button', { name: 'Move project' })).toBeEnabled()
})

test('the window fits a phone', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await newProject(page, 'Shop')
  await newTeam(page, 'Bakery')
  await page.setViewportSize({ width: 390, height: 844 })
  await page.goto(podnest.url)
  await page.getByRole('link', { name: 'Shop', exact: true }).click()
  await openProjectSettings(page)
  await page.getByRole('button', { name: 'Move project' }).click()
  const form = page.getByRole('dialog', { name: 'Move Shop to another team' })
  await expect(form.getByText('Ready to move')).toBeVisible()
  await expect(form.getByRole('button', { name: 'Move project' })).toBeInViewport()
  const wide = await page.evaluate(
    () => document.documentElement.scrollWidth > document.documentElement.clientWidth,
  )
  expect(wide).toBe(false)
  await picture(page, 'phone')
})

test('with two teams, a project says whose it is, and one team can be looked at alone', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  await newProject(page, 'Website')
  await page.goto(podnest.url)
  const cards = page.getByRole('list', { name: 'Projects' }).getByRole('listitem')
  const teams = page.getByRole('group', { name: 'Team' })
  const { teams: mine } = await (await page.request.get(`${podnest.url}/api/v1/me`)).json()
  const first: string = mine[0].name
  await expect(cards).toHaveCount(1)
  // Only one team: nothing to tell apart.
  await expect(cards).not.toContainText(first)
  await expect(teams).toBeHidden()

  await newTeam(page, 'Bakery')
  await page.goto(podnest.url)
  await expect(cards).toContainText(first)
  // Every project is of one team, so there is nothing to choose yet.
  await expect(teams).toBeHidden()

  await page.getByRole('button', { name: 'New project' }).click()
  const form = page.getByRole('dialog')
  await form.getByLabel('Name', { exact: true }).fill('Website')
  await form.getByLabel('Team').selectOption('Bakery')
  await form.getByRole('button', { name: 'Create project' }).click()
  await expect(title(page, 'Website')).toBeVisible()
  await page.goto(podnest.url)
  await expect(cards).toHaveCount(2)
  await expect(cards.filter({ hasText: 'Bakery' })).toHaveCount(1)
  await picture(page, 'teams')

  await teams.getByRole('button', { name: 'Bakery' }).click()
  await expect(cards).toHaveCount(1)
  await expect(cards).toContainText('Bakery')
  await teams.getByRole('button', { name: 'All teams' }).click()
  await expect(cards).toHaveCount(2)
})
