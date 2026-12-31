import type { Page } from '@playwright/test'
import { expect, setUp, test, type Podnest } from './podnest.ts'

const region = (page: Page, name: string) => page.getByRole('region', { name, exact: true })
const callback = 'https://podnest.localhost/api/v1/sign-in/with/gitlab/callback'

test.describe('with a domain', () => {
  test.use({ domain: 'podnest.localhost' })

  async function switchOn(page: Page, podnest: Podnest) {
    await setUp(page, podnest)
    await page.goto(`${podnest.url}/settings/sign-in`)
    const part = region(page, 'Sign-in with other accounts')
    await part.getByRole('button', { name: 'Set up GitLab' }).click()
    const form = page.getByRole('form', { name: 'GitLab' })
    await expect(
      form.getByLabel('Return address, to enter at GitLab', { exact: true }),
    ).toHaveValue(callback)
    await form.getByLabel(/ID$/).fill('podnest')
    await form.getByLabel(/secret/i).fill('do-not-show-this')
    await form.getByRole('button', { name: 'Switch on' }).click()
    await expect(part.getByRole('button', { name: 'Change GitLab' })).toBeVisible()
    return part
  }

  test('an Owner switches GitLab on, changes it, and switches it off', async ({
    page,
    podnest,
  }) => {
    const part = await switchOn(page, podnest)
    await page.reload()
    await part.getByRole('button', { name: 'Change GitLab' }).click()
    const form = page.getByRole('form', { name: 'GitLab' })
    await expect(form.getByLabel(/ID$/)).toHaveValue('podnest')
    await expect(form.getByLabel(/secret/i)).toHaveValue('')
    await expect(form.getByText('Saved, and never shown again.')).toBeVisible()
    await form.getByRole('button', { name: 'Save' }).click()
    await expect(form).toHaveCount(0)

    // Another app ends the accounts of people, and needs its own secret.
    await part.getByRole('button', { name: 'Change GitLab' }).click()
    await form.getByLabel(/ID$/).fill('another')
    await expect(form.getByText('Everyone has to connect their GitLab account again')).toBeVisible()
    await form.getByRole('button', { name: 'Save' }).click()
    await expect(form).toBeVisible()
    await form.getByLabel(/secret/i).fill('do-not-show-this-one')
    await form.getByRole('button', { name: 'Save' }).click()
    await expect(form).toHaveCount(0)
    await expect(page.locator('body')).not.toContainText('do-not-show')

    await part.getByRole('button', { name: 'Switch GitLab off' }).click()
    await page.getByRole('dialog').getByRole('button', { name: 'Switch off' }).click()
    await expect(part.getByRole('button', { name: 'Set up GitLab' })).toBeVisible()
    await page.getByRole('button', { name: 'Undo' }).click()
    await expect(part.getByRole('button', { name: 'Change GitLab' })).toBeVisible()
  })

  test('someone new joins with GitLab instead of a password', async ({
    page,
    podnest,
    browser,
  }) => {
    await switchOn(page, podnest)
    const me = await (await page.request.get(`${podnest.url}/api/v1/me`)).json()
    const team_id = me.teams[0].id
    await page.goto(`${podnest.url}/teams/${team_id}`)
    const invites = region(page, 'Open invites')
    await invites.getByRole('button', { name: 'Invite someone' }).click()
    await invites.getByLabel('Email').fill('bob@example.com')
    await invites.getByLabel('Role', { exact: true }).selectOption({ label: 'Member' })
    await invites.getByRole('button', { name: 'Make invite link' }).click()
    const link = await page.getByLabel('Invite link', { exact: true }).inputValue()
    const token = new URL(link).searchParams.get('token')!

    const bob = await browser.newPage()
    const asked: string[] = []
    await bob.route('https://gitlab.com/**', (route) => {
      asked.push(route.request().url())
      return route.fulfill({
        contentType: 'text/html',
        body: '<h1>GitLab</h1>',
      })
    })
    await bob.goto(`${podnest.url}/invite?token=${token}`)
    const join = bob.getByRole('button', { name: 'Join with GitLab' })
    await join.click()
    // The name is needed first.
    await expect(bob.getByLabel('Your name')).toBeFocused()
    await bob.getByLabel('Your name').fill('Bob')
    await join.click()
    await expect(bob.getByRole('heading', { name: 'GitLab' })).toBeVisible()
    const there = new URL(asked[0]!)
    expect(there.pathname).toBe('/oauth/authorize')
    expect(there.searchParams.get('redirect_uri')).toBe(callback)
    // The invite is as good as a password, so GitLab must not see it.
    expect(asked[0]).not.toContain(token)

    await bob.route('**/api/v1/sign-in/invite/with', (route) => {
      const error = {
        code: 'conflict',
        message: 'This provider cannot be reached right now.',
      }
      return route.fulfill({ status: 409, json: { error } })
    })
    await bob.goto(`${podnest.url}/invite?token=${token}`)
    await bob.getByLabel('Your name').fill('Bob')
    await join.click()
    await expect(bob.getByRole('alert')).toContainText('cannot be reached')
    await bob.close()
  })
})

test('without a domain the settings say what is missing', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await page.goto(`${podnest.url}/settings/sign-in`)
  await expect(
    region(page, 'Sign-in with other accounts').getByText('needs a domain for the dashboard'),
  ).toBeVisible()
})

test.describe('on a phone', () => {
  test.use({ domain: 'podnest.localhost', viewport: { width: 390, height: 844 } })

  test('the names of the accounts stay on one line', async ({ page, podnest }) => {
    await setUp(page, podnest)
    await page.goto(`${podnest.url}/settings/sign-in`)
    const name = page.getByRole('rowheader', { name: 'Infomaniak' })
    await expect(name).toBeVisible()
    expect((await name.boundingBox())?.height).toBeLessThan(70)
    await expect(page.getByRole('button', { name: 'Set up Infomaniak' })).toBeInViewport()
  })
})
