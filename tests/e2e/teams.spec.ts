import type { Browser, Locator, Page } from '@playwright/test'
import { expect, openSettings, setUp, test, type Podnest } from './podnest.ts'

const part = (page: Page, name: string) =>
  page.getByRole('navigation', { name: 'Parts' }).getByRole('link', { name })
const area = (page: Page, name: string) =>
  page.getByRole('navigation', { name: 'Settings' }).getByRole('link', { name })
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
  const invites = region(page, 'Open invites')
  await invites.getByRole('button', { name: 'Invite someone' }).click()
  await invites.getByLabel('Email').fill(email)
  await choose(invites, 'Where', where)
  await choose(invites, 'Role', role)
  await invites.getByRole('button', { name: 'Make invite link' }).click()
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
  await expect(page.getByRole('heading', { name: 'Teams', level: 1 })).toBeVisible()
  return page
}

async function teamName(page: Page) {
  await openSettings(page, 'Teams')
  return await page.getByRole('main').getByRole('listitem').getByRole('link').first().innerText()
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
  await expect(invites.getByText('Member in My Shop')).toBeVisible()

  const bob = await join(browser, link, 'Bob')
  await expect(bob.getByRole('main').getByRole('link', { name: team })).toBeVisible()

  await page.reload()
  await expect(invites.getByText('No invite is open.')).toBeVisible()
  const people = region(page, 'People')
  await expect(people.getByText('Member in My Shop')).toBeVisible()

  await people.getByRole('button', { name: 'Change Bob: Member in My Shop' }).click()
  await choose(people, 'Where', 'The whole team')
  await choose(people, 'Role', 'Admin')
  await people.getByRole('button', { name: 'Save role' }).click()
  await expect(people.getByText('Admin in the whole team')).toBeVisible()
  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(people.getByText('Member in My Shop')).toBeVisible()

  await people.getByRole('button', { name: 'Remove Bob: Member in My Shop' }).click()
  const question = page.getByRole('dialog', { name: 'Remove Bob from the team?' })
  await expect(question.getByText('bob@example.com: Member in My Shop.')).toBeVisible()
  await question.getByRole('button', { name: 'Remove from team' }).click()
  await expect(people.getByRole('heading', { name: 'Bob' })).toHaveCount(0)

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

test('an Admin is only offered what they may give', async ({ page, podnest, browser }) => {
  const team = await start(page, podnest)
  const bob = await join(browser, await invite(page, 'bob@example.com', 'Admin'), 'Bob')
  await openTeam(bob, team)
  await expect(bob.getByRole('button', { name: /^Change Bob/ })).toBeVisible()
  await expect(bob.getByRole('button', { name: /^Remove Ada/ })).toHaveCount(0)
  const invites = region(bob, 'Open invites')
  await invites.getByRole('button', { name: 'Invite someone' }).click()
  await expect(invites.getByLabel('Role', { exact: true }).getByRole('option')).toHaveText([
    'Choose a role',
    'Admin',
    'Member',
  ])
  await part(bob, 'Settings').click()
  await expect(bob.getByText('Only an Owner of this team can change it.')).toBeVisible()
  await part(bob, 'Roles').click()
  await expect(bob.getByRole('heading', { name: /^Owner/ })).toBeVisible()
  await expect(bob.getByRole('button', { name: 'New role' })).toHaveCount(0)
})

test('an invite that was taken back does not work', async ({ page, podnest, browser }) => {
  await start(page, podnest)
  const link = await invite(page, 'bob@example.com', 'Member')
  await page.getByRole('button', { name: 'Take back the invite for bob@example.com' }).click()
  await page.getByRole('dialog').getByRole('button', { name: 'Take back invite' }).click()
  await expect(page.getByText('No invite is open.')).toBeVisible()

  const context = await browser.newContext()
  const stranger = await context.newPage()
  await stranger.goto(link)
  await expect(stranger.getByText('This invite does not work.')).toBeVisible()
  await stranger.goto(`${podnest.url}/invite`)
  await expect(stranger.getByText('This invite does not work.')).toBeVisible()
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
  const main = bob.getByRole('main')
  await expect(main.getByRole('link', { name: 'Second team' })).toBeVisible()
  await expect(main.getByRole('link', { name: first })).toBeVisible()
})

test('a role is made, changed and deleted', async ({ page, podnest }) => {
  await start(page, podnest)
  await part(page, 'Roles').click()
  const roles = region(page, 'Roles')
  await roles.getByRole('button', { name: 'New role' }).click()
  await roles.getByLabel('Name', { exact: true }).fill('Tester')
  await roles.getByLabel('Read everything').check()
  const deploys = roles.getByRole('group', { name: 'Deploys' })
  await expect(deploys.getByLabel('read')).toBeChecked()
  await expect(deploys.getByLabel('read')).toBeDisabled()
  await deploys.getByLabel('create').check()
  await roles.getByRole('button', { name: 'Create role' }).click()
  await expect(roles.getByText('Read everything, Deploys: create.')).toBeVisible()

  await roles.getByRole('button', { name: 'Change Tester' }).click()
  await expect(deploys.getByLabel('create')).toBeChecked()
  await deploys.getByLabel('everything').check()
  await roles.getByLabel('Other permissions').fill('not a permission')
  await roles.getByRole('button', { name: 'Save role' }).click()
  await expect(roles.getByRole('alert')).toContainText('A permission looks like')
  await roles.getByLabel('Other permissions').fill('servers.mount')
  await roles.getByRole('button', { name: 'Save role' }).click()
  await expect(
    roles.getByText('Read everything, Deploys: everything, Servers: mount.'),
  ).toBeVisible()

  await roles.getByRole('button', { name: 'Delete Tester' }).click()
  await page.getByRole('dialog').getByRole('button', { name: 'Delete role' }).click()
  await expect(roles.getByRole('heading', { name: 'Tester' })).toHaveCount(0)
  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(roles.getByRole('heading', { name: 'Tester' })).toBeVisible()
  // The built-in roles never change.
  await expect(roles.getByRole('button', { name: 'Change Admin' })).toHaveCount(0)
})

test('a limit is set, changed and removed', async ({ page, podnest }) => {
  await start(page, podnest)
  await part(page, 'Limits').click()
  const limits = region(page, 'Limits')
  await expect(limits.getByText('There are no limits.')).toBeVisible()
  await limits.getByRole('button', { name: 'Set a limit' }).click()
  await choose(limits, 'For', 'My Shop')
  await limits.getByRole('button', { name: 'Set limit' }).click()
  await expect(limits.getByRole('alert')).toContainText('Give at least one limit.')
  await limits.getByLabel('Processor cores').fill('1.5')
  await limits.getByLabel('Memory in MB').fill('1024')
  await limits.getByRole('button', { name: 'Set limit' }).click()
  await expect(limits.getByText('At most 1.5 processor cores, 1 GB memory.')).toBeVisible()

  await limits.getByRole('button', { name: 'Change the limit of My Shop' }).click()
  await limits.getByLabel('Memory in MB').fill('')
  await limits.getByLabel('Number of apps and services').fill('3')
  await limits.getByRole('button', { name: 'Save limit' }).click()
  await expect(limits.getByText('At most 1.5 processor cores, 3 services.')).toBeVisible()

  await limits.getByRole('button', { name: 'Remove the limit of My Shop' }).click()
  await page.getByRole('dialog').getByRole('button', { name: 'Remove limit' }).click()
  await expect(limits.getByText('There are no limits.')).toBeVisible()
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

  const picture = page.getByLabel('Picture')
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
