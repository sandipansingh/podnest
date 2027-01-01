import type { Browser, Locator, Page } from '@playwright/test'
import { expect, openSettings, setUp, test, type Podnest } from './podnest.ts'

const part = (page: Page, name: string) =>
  page.getByRole('navigation', { name: 'Parts' }).getByRole('link', { name })
const region = (page: Page, name: string) => page.getByRole('region', { name, exact: true })
const choose = (box: Locator, label: string, option: string) =>
  box.getByLabel(label, { exact: true }).selectOption({ label: option })

async function openTeam(page: Page, name = 'My team') {
  await openSettings(page, 'Teams')
  await page.getByRole('main').getByRole('link', { name }).click()
  await expect(page.getByRole('heading', { name, level: 1 })).toBeVisible()
}

async function newProject(page: Page, name: string) {
  await page.getByRole('link', { name: 'Podnest', exact: true }).click()
  await page.getByRole('button', { name: 'New project' }).click()
  await page.getByLabel('Name', { exact: true }).fill(name)
  await page.getByRole('button', { name: 'Create project' }).click()
  await expect(page.getByRole('heading', { name, level: 1 })).toBeVisible()
}

/** Makes an invite on the page of the team, and gives its link. */
async function invite(page: Page, email: string, role: string, where = 'The whole team') {
  await page.getByRole('button', { name: 'Invite someone' }).click()
  const form = page.getByRole('dialog', { name: /^Invite someone to/ })
  await form.getByLabel('Email').fill(email)
  await choose(form, 'Where', where)
  await choose(form, 'Role', role)
  await form.getByRole('button', { name: 'Make invite link' }).click()
  const link = await page.getByLabel('Invite link', { exact: true }).inputValue()
  await page.getByRole('button', { name: 'I saved it' }).click()
  await expect(page.getByLabel('Invite link', { exact: true })).toBeHidden()
  return link
}

/** A new person joins with a link, in a browser of their own. */
async function join(browser: Browser, link: string, name: string) {
  const context = await browser.newContext()
  const page = await context.newPage()
  await page.goto(link)
  await page.getByLabel('Your name').fill(name)
  await page.getByLabel('Password').fill('a long enough password')
  await page.getByRole('button', { name: 'Create account and join' }).click()
  await expect(page.getByRole('heading', { name: 'Projects', level: 1 })).toBeVisible()
  await openSettings(page, 'Teams')
  return page
}

async function teamName(page: Page) {
  await openSettings(page, 'Teams')
  return await page.getByRole('main').getByRole('table').getByRole('link').first().innerText()
}

async function start(page: Page, podnest: Podnest) {
  await setUp(page, podnest)
  await newProject(page, 'My Shop')
  const team = await teamName(page)
  await openTeam(page, team)
  return team
}

test('someone is invited, joins, gets another role and is removed', async ({
  page,
  podnest,
  browser,
}) => {
  const team = await start(page, podnest)
  const link = await invite(page, 'bob@example.com', 'Member', 'Only My Shop')
  const invites = region(page, 'Open invites')
  await expect(invites.getByRole('row', { name: 'bob@example.com Member My Shop' })).toBeVisible()

  const bob = await join(browser, link, 'Bob')
  await expect(bob.getByRole('main').getByRole('link', { name: team })).toBeVisible()

  await page.reload()
  const people = region(page, 'People')
  const bobIs = (role: string) => people.getByRole('row', { name: `Bob bob@example.com ${role}` })
  await expect(bobIs('Member My Shop')).toBeVisible()
  await expect(invites).toHaveCount(0)

  await people.getByRole('button', { name: 'Change Bob: Member in My Shop' }).click()
  const form = page.getByRole('dialog', { name: 'Change the role of Bob' })
  await choose(form, 'Where', 'The whole team')
  await choose(form, 'Role', 'Admin')
  await form.getByRole('button', { name: 'Save role' }).click()
  await expect(bobIs('Admin The whole team')).toBeVisible()
  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(bobIs('Member My Shop')).toBeVisible()

  await people.getByLabel('Find a person').fill('ada@')
  await expect(bobIs('')).toHaveCount(0)
  await people.getByLabel('Find a person').fill('')
  await people.getByLabel('Role', { exact: true }).selectOption({ label: 'Member' })
  await expect(people.getByRole('row')).toHaveCount(2)

  await people.getByRole('button', { name: 'Remove Bob: Member in My Shop' }).click()
  const question = page.getByRole('dialog', { name: 'Remove Bob from the team?' })
  await expect(question.getByText('bob@example.com: Member in My Shop.')).toBeVisible()
  await question.getByRole('button', { name: 'Remove from team' }).click()
  await expect(page.getByRole('row', { name: /^Bob/ })).toHaveCount(0)

  await bob.reload()
  await expect(bob.getByText('You are not in a team.')).toBeVisible()
})

test('the last Owner stays, and the reason is shown', async ({ page, podnest }) => {
  await start(page, podnest)
  await page.getByRole('button', { name: 'Remove Ada: Owner in the whole team' }).click()
  const question = page.getByRole('dialog')
  await expect(question.getByText('You lose all access')).toBeVisible()
  await question.getByRole('button', { name: 'Remove from team' }).click()
  await expect(question.getByRole('alert')).toContainText('A team needs at least one Owner')
})

test('accounts are deleted by their person, or by the owner once they are in no team', async ({
  page,
  podnest,
  browser,
}) => {
  await start(page, podnest)
  const bob = await join(browser, await invite(page, 'bob@example.com', 'Member'), 'Bob')
  await page.reload()
  await bob.goto(new URL('/account', page.url()).href)
  await bob.getByRole('button', { name: 'Delete account' }).click()
  const sure = bob.getByRole('dialog', { name: 'Delete the account bob@example.com?' })
  await sure.getByRole('button', { name: 'Delete account' }).click()
  await expect(bob.getByRole('button', { name: 'Sign in', exact: true })).toBeVisible()

  await join(browser, await invite(page, 'bob@example.com', 'Member'), 'Bob Two')
  await page.reload()
  await page.getByRole('button', { name: /^Remove Bob Two/ }).click()
  await page.getByRole('button', { name: 'Remove from team' }).click()
  // Leaving the page at once would stop the request.
  await expect(page.getByRole('row', { name: /^Bob Two/ })).toHaveCount(0)
  await page.goto(new URL('/teams', page.url()).href)
  await page.getByRole('button', { name: 'Delete the account of Bob Two' }).click()
  const last = page.getByRole('dialog', { name: 'Delete the account of Bob Two?' })
  await last.getByRole('button', { name: 'Delete account' }).click()
  await expect(page.getByText('People without a team')).toHaveCount(0)

  await page.goto(new URL('/account', page.url()).href)
  await page.getByRole('button', { name: 'Delete account' }).click()
  await page.getByRole('dialog').getByRole('button', { name: 'Delete account' }).click()
  await expect(page.getByText('You are the last Owner of the team')).toBeVisible()
})

test('the owner helps somebody who forgot their password', async ({ page, podnest, browser }) => {
  await start(page, podnest)
  const bob = await join(browser, await invite(page, 'bob@example.com', 'Member'), 'Bob')
  await page.reload()
  await expect(page.getByRole('button', { name: 'Help Ada to sign in' })).toHaveCount(0)
  await page.getByRole('button', { name: 'Help Bob to sign in' }).click()
  const form = page.getByRole('dialog')
  await form.getByRole('button', { name: 'Remove codes and passkeys' }).click()
  await expect(form.getByText('has neither two-factor codes nor passkeys')).toBeVisible()
  await form.getByRole('button', { name: 'Make a link for a new password' }).click()
  const link = await form.getByLabel('Link for a new password', { exact: true }).inputValue()
  await bob.goto(link)
  await bob.getByLabel('New password').fill('another long password')
  await bob.getByRole('button', { name: 'Save new password' }).click()
  await bob.getByRole('link', { name: 'Sign in' }).click()
  await bob.getByLabel('Email').fill('bob@example.com')
  await bob.getByLabel('Password').fill('another long password')
  await bob.getByRole('button', { name: 'Sign in' }).click()
  await expect(bob.getByRole('heading', { name: 'Projects', level: 1 })).toBeVisible()
})

test('an Admin is only offered what they may give', async ({ page, podnest, browser }) => {
  const team = await start(page, podnest)
  const bob = await join(browser, await invite(page, 'bob@example.com', 'Admin'), 'Bob')
  await openTeam(bob, team)
  await expect(bob.getByRole('button', { name: /^Change Bob/ })).toBeVisible()
  await expect(bob.getByRole('button', { name: /^Remove Ada/ })).toHaveCount(0)
  await bob.getByRole('button', { name: 'Invite someone' }).click()
  const form = bob.getByRole('dialog')
  await expect(form.getByLabel('Role', { exact: true }).getByRole('option')).toHaveText([
    'Choose a role',
    'Admin',
    'Member',
  ])
  await form.getByRole('button', { name: 'Cancel' }).click()
  await part(bob, 'Settings').click()
  await expect(bob.getByText('Only an Owner of this team can change it.')).toBeVisible()
  await part(bob, 'Roles').click()
  await expect(bob.getByRole('row', { name: /^Owner Everything/ })).toBeVisible()
  await expect(bob.getByRole('button', { name: 'New role' })).toHaveCount(0)
})

test('whoever removes somebody sees which of their keys stop', async ({
  page,
  podnest,
  browser,
}) => {
  await start(page, podnest)
  const bob = await join(browser, await invite(page, 'bob@example.com', 'Member'), 'Bob')
  await openSettings(bob, 'API keys')
  await bob.getByRole('button', { name: 'New key' }).click()
  await bob.getByLabel('Name', { exact: true }).fill('Nightly script')
  // Only an owner decides that.
  await expect(bob.getByLabel('The key belongs to the team')).toHaveCount(0)
  await bob.getByRole('checkbox', { name: 'Read everything' }).check()
  await bob.getByRole('button', { name: 'Create key' }).click()
  await bob.getByRole('button', { name: 'I saved it' }).click()
  await page.reload()
  await page.getByRole('button', { name: /^Remove Bob/ }).click()
  await expect(page.getByRole('dialog')).toContainText('These API keys stop working: Nightly script')
})

test('an invite that was taken back does not work', async ({ page, podnest, browser }) => {
  await start(page, podnest)
  const link = await invite(page, 'bob@example.com', 'Member')
  await page.getByRole('button', { name: 'Take back the invite for bob@example.com' }).click()
  await page.getByRole('dialog').getByRole('button', { name: 'Take back invite' }).click()
  await expect(region(page, 'Open invites')).toHaveCount(0)

  const context = await browser.newContext()
  const stranger = await context.newPage()
  await stranger.goto(link)
  await expect(stranger.getByText('This invite does not work.')).toBeVisible()
  await stranger.goto(`${podnest.url}/invite`)
  await expect(stranger.getByText('This invite does not work.')).toBeVisible()
})

/** The program refuses mail servers on this machine, so the emails are played here. */
test('an invite goes out by email, and gets a new link when it is too old', async ({
  page,
  podnest,
}) => {
  await start(page, podnest)
  await page.getByRole('button', { name: 'Invite someone' }).click()
  await expect(page.getByLabel('Also send the link by email')).toHaveCount(0)
  await page.getByRole('dialog').getByRole('button', { name: 'Cancel' }).click()
  await invite(page, 'bob@example.com', 'Member')

  await page.route('**/api/v1/sign-in/forgot-password', (route) =>
    route.fulfill({ json: { available: true } }),
  )
  await page.route('**/api/v1/invites?*', async (route) => {
    const answer = await route.fetch()
    const all = (await answer.json()) as { items: { expires_at: number }[] }
    const items = all.items.map((one) => ({ ...one, expires_at: 1000 }))
    await route.fulfill({ json: { ...all, items } })
  })
  const sent: unknown[] = []
  await page.route('**/api/v1/invites', async (route) => {
    sent.push(route.request().postDataJSON())
    const url = 'https://deploy.example.com/invite?token=x'
    await route.fulfill({ json: { id: 'inv_1', url, audit_event_id: 'evt_1' } })
  })
  await page.reload()
  const row = region(page, 'Open invites').getByRole('row', { name: 'bob@example.com' })
  await expect(row.getByText('Too old')).toBeVisible()
  await row.getByRole('button', { name: 'Make a new link for bob@example.com' }).click()
  const form = page.getByRole('dialog')
  await form.getByLabel('Also send the link by email').check()
  await form.getByRole('button', { name: 'Make invite link' }).click()
  await expect(page.getByText('Podnest sends it to bob@example.com now.')).toBeVisible()
  expect(sent).toMatchObject([{ email: 'bob@example.com', send_email: true }])
})

test('an invite for another email asks to sign in with that one', async ({ page, podnest }) => {
  await start(page, podnest)
  const link = await invite(page, 'bob@example.com', 'Member')
  await page.goto(link)
  await expect(page.getByText('You are signed in as ada@example.com')).toBeVisible()
  await page.getByRole('button', { name: 'Sign in as someone else' }).click()
  await expect(page.getByRole('heading', { name: 'Sign in' })).toBeVisible()
  // After signing in, the person is back at the invite.
  await page.getByLabel('Email').fill('ada@example.com')
  await page.getByLabel('Password').fill('a long enough password')
  await page.getByRole('button', { name: 'Sign in' }).click()
  await expect(page.getByRole('heading', { name: 'Join a team' })).toBeVisible()
})

test('someone with an account joins a second team', async ({ page, podnest, browser }) => {
  const first = await start(page, podnest)
  const bob = await join(browser, await invite(page, 'bob@example.com', 'Member'), 'Bob')
  await openSettings(page, 'Teams')
  await page.getByRole('button', { name: 'New team' }).click()
  await page.getByLabel('Name', { exact: true }).fill('Second team')
  await page.getByRole('button', { name: 'Create team' }).click()
  await expect(page.getByRole('heading', { name: 'Second team', level: 1 })).toBeVisible()
  const link = await invite(page, 'bob@example.com', 'Admin')

  await bob.goto(link)
  await expect(bob.getByText('Second team')).toBeVisible()
  await bob.getByRole('button', { name: 'Join' }).click()
  await expect(bob).toHaveURL(/\/projects$/)
  await bob.goto(`${podnest.url}/teams`)
  const main = bob.getByRole('main')
  await expect(main.getByRole('link', { name: 'Second team' })).toBeVisible()
  await expect(main.getByRole('link', { name: first })).toBeVisible()
})

test('a role is made, changed and deleted', async ({ page, podnest }) => {
  await start(page, podnest)
  await part(page, 'Roles').click()
  const roles = region(page, 'Roles')
  await page.getByRole('button', { name: 'New role' }).click()
  const form = page.getByRole('dialog')
  await form.getByLabel('Name', { exact: true }).fill('Tester')
  await form.getByLabel('Read everything').check()
  const deploys = form.getByRole('group', { name: 'Deploys' })
  await expect(deploys.getByLabel('read')).toBeChecked()
  await expect(deploys.getByLabel('read')).toBeDisabled()
  await deploys.getByLabel('create').check()
  await form.getByRole('button', { name: 'Create role' }).click()
  await expect(roles.getByText('Read everything, Deploys: create')).toBeVisible()

  await roles.getByRole('button', { name: 'Change Tester' }).click()
  await expect(deploys.getByLabel('create')).toBeChecked()
  await deploys.getByLabel('everything').check()
  await form.getByLabel('Other permissions').fill('not a permission')
  await form.getByRole('button', { name: 'Save role' }).click()
  await expect(form.getByRole('alert')).toContainText('A permission looks like')
  await form.getByLabel('Other permissions').fill('')
  const servers = form.getByRole('group', { name: 'Servers' })
  await servers.getByLabel('use its folders (full control)').check()
  await form.getByRole('button', { name: 'Save role' }).click()
  await expect(
    roles.getByText('Read everything, Deploys: everything, Servers: use its folders (full control)'),
  ).toBeVisible()

  await roles.getByRole('button', { name: 'Show what Tester may do' }).click()
  await expect(form.getByRole('listitem')).toHaveText([
    'Read everything',
    'Deployseverything',
    'Serversuse its folders (full control)',
  ])
  await form.getByRole('button', { name: 'Close' }).click()

  await roles.getByRole('button', { name: 'Delete Tester' }).click()
  await page.getByRole('dialog').getByRole('button', { name: 'Delete role' }).click()
  await expect(roles.getByRole('row', { name: /^Tester/ })).toHaveCount(0)
  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(roles.getByRole('row', { name: /^Tester/ })).toBeVisible()
  // The built-in roles never change.
  await expect(roles.getByRole('button', { name: 'Change Admin' })).toHaveCount(0)
})

test('a limit is set, changed and removed', async ({ page, podnest }) => {
  await start(page, podnest)
  await part(page, 'Limits').click()
  const limits = region(page, 'Limits')
  await expect(limits.getByText('There are no limits.', { exact: false })).toBeVisible()
  await page.getByRole('button', { name: 'Set a limit' }).click()
  const form = page.getByRole('dialog')
  await choose(form, 'For', 'My Shop')
  await form.getByRole('button', { name: 'Set limit' }).click()
  await expect(form.getByRole('alert')).toContainText('Give at least one limit.')
  await form.getByLabel('Processor cores').fill('1.5')
  await form.getByLabel('Memory in MB').fill('1024')
  await form.getByRole('button', { name: 'Set limit' }).click()
  await expect(
    limits.getByRole('row', { name: 'My Shop Project 1.5 cores 1 GB No limit' }),
  ).toBeVisible()

  await limits.getByRole('button', { name: 'Change the limit of My Shop' }).click()
  await form.getByLabel('Memory in MB').fill('')
  await form.getByLabel('Number of apps and services').fill('3')
  await form.getByRole('button', { name: 'Save limit' }).click()
  await expect(
    limits.getByRole('row', { name: 'My Shop Project 1.5 cores No limit 3' }),
  ).toBeVisible()

  await limits.getByRole('button', { name: 'Remove the limit of My Shop' }).click()
  await page.getByRole('dialog').getByRole('button', { name: 'Remove limit' }).click()
  await expect(limits.getByText('There are no limits.', { exact: false })).toBeVisible()
})

test('new apps start with the defaults of their team', async ({ page, podnest }) => {
  await start(page, podnest)
  await part(page, 'Limits').click()
  const newApps = region(page, 'New apps')
  await expect(newApps).toContainText('512 MB of memory')
  await newApps.getByRole('button', { name: 'Change defaults' }).click()
  const form = page.getByRole('dialog')
  await form.getByLabel('Memory in MB').fill('1024')
  await form.getByLabel('Processor cores').fill('0.5')
  await form.getByRole('button', { name: 'Save defaults' }).click()
  await expect(newApps).toContainText('1 GB of memory')
  await expect(newApps).toContainText('0.5 cores of the processor')

  const { items } = await (await page.request.get(`${podnest.url}/api/v1/projects`)).json()
  await page.goto(`${podnest.url}/projects/${items[0].id}/new-app`)
  await page.getByRole('radio', { name: 'Docker image' }).check()
  await page.getByLabel('Image', { exact: true }).fill('nginx:1.29')
  await page.getByLabel('Name', { exact: true }).fill('Web')
  await page.getByText('More settings', { exact: true }).click()
  await expect(page.getByLabel('Memory in MB')).toHaveValue('1024')
  await expect(page.getByLabel('Processor cores')).toHaveValue('0.5')
  // An empty field means no limit, also when the team has a default.
  await page.getByLabel('Processor cores').fill('')
  await page.getByRole('button', { name: 'Create without deploying' }).click()
  await page.waitForURL(/\/apps\//)
  const app = page.url().split('/apps/')[1]
  const made = await (await page.request.get(`${podnest.url}/api/v1/services/${app}`)).json()
  expect(made.settings.memory_mb).toBe(1024)
  expect(made.settings.cpu_milli ?? null).toBeNull()
})

test('a team is renamed, gets a logo and is deleted', async ({ page, podnest }) => {
  const first = await start(page, podnest)
  await openSettings(page, 'Teams')
  await page.getByRole('button', { name: 'New team' }).click()
  await page.getByLabel('Name', { exact: true }).fill('Second')
  await page.getByRole('button', { name: 'Create team' }).click()
  await part(page, 'Settings').click()
  await page.getByLabel('Name', { exact: true }).fill('Second team')
  await page.getByRole('button', { name: 'Save' }).click()
  await expect(page.getByRole('heading', { name: 'Second team', level: 1 })).toBeVisible()

  const picture = page.getByLabel('Logo', { exact: true })
  await picture.setInputFiles({
    name: 'big.png',
    mimeType: 'image/png',
    buffer: Buffer.alloc(151 * 1024),
  })
  await expect(page.getByText('The logo is larger than 150 KB.')).toBeVisible()
  const dot =
    'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg=='
  await picture.setInputFiles({
    name: 'dot.png',
    mimeType: 'image/png',
    buffer: Buffer.from(dot, 'base64'),
  })
  const logo = page.getByRole('img', { name: 'Logo of Second team' })
  await expect(logo).toBeVisible()
  await expect(logo).toHaveJSProperty('naturalWidth', 1)
  await page.getByRole('button', { name: 'Remove logo' }).click()
  await expect(logo).toBeHidden()

  await page.getByRole('button', { name: 'Delete team' }).click()
  await page.getByRole('button', { name: 'Delete team for good' }).click()
  await expect(page.getByRole('heading', { name: 'Teams', level: 1 })).toBeVisible()
  await expect(page.getByRole('link', { name: 'Second team' })).toHaveCount(0)

  // The whole install belongs to the first one.
  await openTeam(page, first)
  await part(page, 'Settings').click()
  await page.getByRole('button', { name: 'Delete team' }).click()
  await page.getByRole('button', { name: 'Delete team for good' }).click()
  await expect(page.getByRole('dialog').getByRole('alert')).toContainText('the first team')
})

test('people and their buttons fit on a phone', async ({ page, podnest }) => {
  await start(page, podnest)
  await page.setViewportSize({ width: 390, height: 844 })
  const button = page.getByRole('button', { name: 'Change Ada: Owner in the whole team' })
  await expect(button).toBeInViewport({ ratio: 1 })
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(390)
  const table = page.getByRole('table', { name: 'People' }).locator('..')
  expect(await table.evaluate((box) => box.scrollWidth - box.clientWidth)).toBe(0)
  await button.click()
  await expect(page.getByRole('dialog', { name: 'Change the role of Ada' })).toBeVisible()
})
