import type { Browser, Page } from '@playwright/test'
import { expect, openSettings, setUp, test, type Podnest } from './podnest.ts'

/** Opens an invite on a phone, and fills in the form. */
async function openInvite(owner: Page, podnest: Podnest, browser: Browser) {
  await setUp(owner, podnest)
  await openSettings(owner, 'Teams')
  await owner.getByRole('main').getByRole('table').getByRole('link').first().click()
  await owner.getByRole('button', { name: 'Invite someone' }).click()
  const form = owner.getByRole('dialog', { name: /^Invite someone to/ })
  await form.getByLabel('Email').fill('bob@example.com')
  await form.getByLabel('Role', { exact: true }).selectOption({ label: 'Member' })
  await form.getByRole('button', { name: 'Make invite link' }).click()
  const link = await owner.getByLabel('Invite link', { exact: true }).inputValue()

  const context = await browser.newContext({
    viewport: { width: 390, height: 844 },
    hasTouch: true,
    isMobile: true,
  })
  const page = await context.newPage()
  await page.goto(link)
  await page.getByLabel('Your name').fill('Bob')
  await page.getByLabel('Password').fill('a long enough password')
  return page
}

const join = (page: Page) => page.getByRole('button', { name: 'Create account and join' }).click()
const projects = (page: Page) => page.getByRole('heading', { name: 'Projects', level: 1 })

/** Loses a file of the dashboard as a bad connection does, and counts how often. */
async function lose(page: Page, file: string, times = Infinity) {
  const lost = { count: 0 }
  await page.route(`**/assets/${file}-*.js`, (route) => {
    if (lost.count >= times) return route.continue()
    lost.count += 1
    return route.abort('connectionreset')
  })
  return lost
}

test('a file that is lost once after joining does not stop the page', async ({
  page: owner,
  podnest,
  browser,
}) => {
  const page = await openInvite(owner, podnest, browser)
  const lost = await lose(page, 'Projects', 1)
  await join(page)
  await expect(projects(page)).toBeVisible()
  expect(lost.count).toBe(1)
})

test('a file that Podnest could not give while it started again comes after all', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  let tries = 0
  // Safari keeps this answer, and would not ask again.
  await page.route('**/assets/Deploys-*.js', (route) =>
    (tries += 1) === 1 ? route.fulfill({ status: 502 }) : route.continue(),
  )
  await page.getByRole('link', { name: 'Deploys', exact: true }).click()
  await expect(page.getByRole('heading', { name: 'Deploys', level: 1 })).toBeVisible()
})

test('a file that stays lost leaves a page to go on from, and no loop', async ({
  page: owner,
  podnest,
  browser,
}) => {
  const page = await openInvite(owner, podnest, browser)
  const lost = await lose(page, 'Projects')
  await join(page)
  await expect(page.getByRole('heading', { name: 'This page did not load' })).toBeVisible()
  // The menu still works.
  await expect(page.getByRole('button', { name: 'Menu' })).toBeVisible()
  const before = lost.count
  await page.waitForTimeout(2_000)
  expect(lost.count).toBe(before)

  await page.unroute('**/assets/Projects-*.js')
  await page.getByRole('button', { name: 'Try again' }).click()
  await expect(projects(page)).toBeVisible()
})

test('a lost file before signing in leaves a page to go on from', async ({ page, podnest }) => {
  await lose(page, 'SignIn')
  await page.goto(`${podnest.url}/sign-in`)
  await expect(page.getByRole('heading', { name: 'This page did not load' })).toBeVisible()
  await page.unroute('**/assets/SignIn-*.js')
  await page.getByRole('button', { name: 'Try again' }).click()
  await expect(page.getByLabel('Email')).toBeVisible()
})

test.describe(() => {
  // With less motion the next page is asked for at once, and then Playwright sees no more of this one
  // in WebKit.
  test.use({ contextOptions: { reducedMotion: 'no-preference' } })
  test('after joining, there is a link in case the next page is slow', async ({
    page: owner,
    podnest,
    browser,
  }) => {
    const page = await openInvite(owner, podnest, browser)
    // The next page never comes.
    await page.route('**/projects', () => {})
    await join(page)
    await expect(page.getByText('You are in.')).toBeVisible()
    await expect(page.getByRole('link', { name: 'open your projects' })).toHaveAttribute(
      'href',
      '/projects',
    )
  })
})
