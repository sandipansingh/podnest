import { createHmac } from 'node:crypto'
import type { Page } from '@playwright/test'
import { expect, owner, setUp, signIn, test, type Podnest } from './podnest.ts'

const region = (page: Page, name: string) => page.getByRole('region', { name, exact: true })

/** What an authenticator app shows for a key. `later` counts in steps of 30 seconds. */
function codeOf(key: string, later = 0) {
  const letters = 'ABCDEFGHIJKLMNOPQRSTUVWXYZ234567'
  const bits = [...key].map((one) => letters.indexOf(one).toString(2).padStart(5, '0')).join('')
  const bytes = (bits.match(/.{8}/g) ?? []).map((byte) => parseInt(byte, 2))
  const step = Buffer.alloc(8)
  step.writeBigUInt64BE(BigInt(Math.floor(Date.now() / 30_000) + later))
  const hash = createHmac('sha1', Buffer.from(bytes)).update(step).digest()
  const number = hash.readUInt32BE(hash[19]! & 15) & 0x7fffffff
  return String(number % 1_000_000).padStart(6, '0')
}

async function account(page: Page, podnest: Podnest) {
  await setUp(page, podnest)
  await page.getByRole('link', { name: 'Your account' }).click()
  await expect(page.getByRole('heading', { name: 'Your account' })).toBeVisible()
}

/** Switches two-factor codes on, and gives the key and the recovery codes. */
async function switchOn(page: Page) {
  const part = region(page, 'Two-factor codes')
  await part.getByRole('button', { name: 'Switch on' }).click()
  await expect(part.getByRole('img', { name: /QR code/ })).toBeVisible()
  const key = await part.locator('code').innerText()
  await part.getByLabel('Code', { exact: true }).fill('000000')
  await part.getByRole('button', { name: 'Switch on' }).click()
  await expect(part.locator('.text-failed')).toBeVisible()
  await part.getByLabel('Code', { exact: true }).fill(codeOf(key))
  await part.getByRole('button', { name: 'Switch on' }).click()
  const codes = region(page, 'Your recovery codes')
  await expect(codes.getByRole('listitem')).toHaveCount(10)
  const recovery = await codes.getByRole('listitem').allInnerTexts()
  await codes.getByRole('button', { name: 'I saved it' }).click()
  await expect(codes).toHaveCount(0)
  await expect(page.locator('body')).not.toContainText(recovery[0]!)
  await expect(part.getByText('They are on.')).toBeVisible()
  return { key, recovery }
}

const signOut = (page: Page) =>
  page.getByRole('complementary').getByRole('button', { name: 'Sign out' }).click()

test('the password is changed', async ({ page, podnest }) => {
  await account(page, podnest)
  const part = region(page, 'Password')
  await part.getByLabel('Current password').fill('not my password')
  await part.getByLabel('New password').fill('another long password')
  await part.getByRole('button', { name: 'Change password' }).click()
  await expect(part.getByText('This is not your current password.')).toBeVisible()
  await part.getByLabel('Current password').fill(owner.password)
  await part.getByRole('button', { name: 'Change password' }).click()
  await expect(part.getByText('Your password was changed.')).toBeVisible()
  await expect(part.getByLabel('New password')).toHaveValue('')

  await signOut(page)
  await signIn(page)
  await expect(page.getByText('The email or the password is wrong.')).toBeVisible()
  await signIn(page, 'another long password')
  await expect(page.getByRole('heading', { name: 'Projects' })).toBeVisible()
})

test('two-factor codes are switched on, asked for, and switched off', async ({ page, podnest }) => {
  await account(page, podnest)
  const { key, recovery } = await switchOn(page)

  await signOut(page)
  await signIn(page)
  await page.getByLabel('Two-factor code').fill('000000')
  await page.getByRole('button', { name: 'Continue' }).click()
  await expect(page.getByText('This code is wrong or was already used.')).toBeVisible()
  await page.getByLabel('Two-factor code').fill(codeOf(key, 1))
  await page.getByRole('button', { name: 'Continue' }).click()
  await expect(page.getByRole('heading', { name: 'Projects' })).toBeVisible()

  await signOut(page)
  await signIn(page)
  await page.getByLabel('Two-factor code').fill(recovery[0]!)
  await page.getByRole('button', { name: 'Continue' }).click()
  await expect(page.getByRole('heading', { name: 'Projects' })).toBeVisible()

  await page.getByRole('link', { name: 'Your account' }).click()
  const part = region(page, 'Two-factor codes')
  await part.getByRole('button', { name: 'Make new recovery codes' }).click()
  await page.getByRole('button', { name: 'Make new codes' }).click()
  const codes = region(page, 'Your recovery codes')
  await expect(codes.getByRole('listitem')).toHaveCount(10)
  await expect(codes).not.toContainText(recovery[1]!)
  await codes.getByRole('button', { name: 'I saved it' }).click()
  await part.getByRole('button', { name: 'Switch off' }).click()
  await page.getByRole('button', { name: 'Switch off codes' }).click()
  await expect(part.getByText('They are off.')).toBeVisible()
})

test('after a while a change asks to sign in again, and then goes on', async ({
  page,
  podnest,
}) => {
  await account(page, podnest)
  let old = true
  await page.route('**/api/v1/me/two-factor', async (route) => {
    if (!old) return route.fallback()
    const error = { code: 'sign_in_again', message: 'Please sign in again first.' }
    await route.fulfill({ status: 403, json: { error } })
  })
  const part = region(page, 'Two-factor codes')
  await part.getByRole('button', { name: 'Switch on' }).click()
  const dialog = page.getByRole('dialog', { name: 'Show that it is you' })
  await dialog.getByRole('button', { name: 'Cancel' }).click()
  await expect(part.getByText('Nothing was changed.')).toBeVisible()

  await part.getByRole('button', { name: 'Switch on' }).click()
  await expect(dialog.getByLabel('Email')).toHaveValue(owner.email)
  await dialog.getByLabel('Password').fill('wrong password')
  await dialog.getByRole('button', { name: 'Sign in' }).click()
  await expect(dialog.getByText('The email or the password is wrong.')).toBeVisible()
  old = false
  await dialog.getByLabel('Password').fill(owner.password)
  await dialog.getByRole('button', { name: 'Sign in' }).click()
  await expect(dialog).toHaveCount(0)
  await expect(part.getByRole('img', { name: /QR code/ })).toBeVisible()
})

test('someone signs out another browser', async ({ page, podnest, browser }) => {
  await account(page, podnest)
  const other = await browser.newPage()
  await other.goto(`${podnest.url}/sign-in`)
  await signIn(other)
  await expect(other.getByRole('heading', { name: 'Projects' })).toBeVisible()

  await page.reload()
  const part = region(page, 'Where you are signed in')
  await expect(part.getByRole('listitem')).toHaveCount(2)
  await expect(part.getByText('this browser')).toHaveCount(1)
  await part.getByRole('button', { name: 'Sign out Chrome on Linux' }).click()
  await expect(part.getByRole('listitem')).toHaveCount(1)
  await other.reload()
  await expect(other.getByRole('heading', { name: 'Sign in' })).toBeVisible()
  await other.close()
})

test('the sign-in page finds the company login, and keeps where to go', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  const me = await (await page.request.get(`${podnest.url}/api/v1/me`)).json()
  const made = await page.request.post(`${podnest.url}/api/v1/sso-connections`, {
    headers: { origin: podnest.url },
    data: {
      team_id: me.teams[0].id,
      kind: 'oidc',
      name: 'Acme',
      domains: ['example.com'],
      settings: { issuer: 'https://login.acme.invalid', client_id: 'a', client_secret: 'b' },
    },
  })
  expect(made.ok(), await made.text()).toBe(true)
  await page.goto(`${podnest.url}/account`)
  await page.route('**/api/v1/sso/*/link', (route) => {
    const error = { code: 'sign_in_again', message: 'Please sign in again first.' }
    return route.fulfill({ status: 403, json: { error } })
  })
  await region(page, 'Company login').getByRole('button', { name: 'Connect Acme' }).click()
  const dialog = page.getByRole('dialog', { name: 'Show that it is you' })
  await dialog.getByRole('button', { name: 'Use company login' }).click()
  await dialog.getByRole('link', { name: 'Continue with Acme' }).click()
  await expect(page).toHaveURL(/problem=unavailable$/)
  await page.goto(podnest.url)
  await expect(page).toHaveURL(`${podnest.url}/account`)
  await signOut(page)

  await page.goto(`${podnest.url}/sign-in?next=/teams`)
  await page.getByLabel('Email').fill('someone@elsewhere.com')
  await page.getByRole('button', { name: 'Use company login' }).click()
  await expect(page.getByText('There is no company login for')).toBeVisible()
  await page.getByRole('button', { name: 'Use another email' }).click()
  await page.getByLabel('Email').fill(owner.email)
  await page.getByRole('button', { name: 'Use company login' }).click()
  await page.getByRole('link', { name: 'Continue with Acme' }).click()
  // The provider does not exist, so the server sends the person back.
  await expect(page).toHaveURL(/\/sign-in\?problem=unavailable$/)
  await expect(page.getByRole('alert')).toContainText('cannot be reached')

  // As if the company had let the person in.
  await page.request.post(`${podnest.url}/api/v1/sign-in`, {
    headers: { origin: podnest.url },
    data: { email: owner.email, password: owner.password },
  })
  await page.goto(podnest.url)
  await expect(page).toHaveURL(`${podnest.url}/teams`)
  await page.goto(podnest.url)
  await expect(page).toHaveURL(`${podnest.url}/projects`)
})

test('a team with only company login gets there from the password', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await signOut(page)
  await page.route('**/api/v1/sign-in', (route) => {
    const error = { code: 'company_login_needed', message: 'Your team allows only company login.' }
    return route.fulfill({ status: 403, json: { error } })
  })
  await page.route('**/api/v1/sso/find?*', (route) =>
    route.fulfill({ json: [{ id: 'sso_1', name: 'Acme' }] }),
  )
  await signIn(page)
  await expect(page.getByRole('alert')).toContainText('only company login')
  const link = page.getByRole('link', { name: 'Continue with Acme' })
  await expect(link).toHaveAttribute('href', '/api/v1/sso/sso_1/start')
})

test.describe('passkeys', () => {
  test.use({ domain: 'podnest.localhost' })

  test('a passkey is added, used to sign in, and removed', async ({ page, podnest }) => {
    // Passkeys need https and the exact address, so the browser asks there and the test passes it on.
    const home = 'https://podnest.localhost'
    await page.route(`${home}/**`, async (route) => {
      const asked = new URL(route.request().url())
      const answer = await route.fetch({
        url: `${podnest.url}${asked.pathname}${asked.search}`,
        headers: { ...(await route.request().allHeaders()), host: 'podnest.localhost' },
        maxRedirects: 0,
      })
      await route.fulfill({ response: answer })
    })
    const devtools = await page.context().newCDPSession(page)
    await devtools.send('WebAuthn.enable')
    await devtools.send('WebAuthn.addVirtualAuthenticator', {
      options: {
        protocol: 'ctap2',
        transport: 'internal',
        hasResidentKey: true,
        hasUserVerification: true,
        isUserVerified: true,
        automaticPresenceSimulation: true,
      },
    })

    await account(page, { ...podnest, url: home })
    const part = region(page, 'Passkeys')
    await expect(part.getByText('You have no passkeys yet.')).toBeVisible()
    await part.getByRole('button', { name: 'Add passkey' }).click()
    await part.getByLabel('Name').fill('My laptop')
    await part.getByRole('button', { name: 'Continue' }).click()
    await expect(part.getByRole('listitem')).toContainText('My laptop')
    await expect(part.getByRole('listitem')).toContainText('Not used yet')

    await part.getByRole('button', { name: 'Add passkey' }).click()
    await part.getByLabel('Name').fill('The same laptop')
    await part.getByRole('button', { name: 'Continue' }).click()
    await expect(part.getByRole('alert')).toContainText('already has a passkey')
    await part.getByRole('button', { name: 'Cancel' }).click()

    await signOut(page)
    await page.getByRole('button', { name: 'Use a passkey' }).click()
    await expect(page.getByRole('heading', { name: 'Projects' })).toBeVisible()

    await page.getByRole('link', { name: 'Your account' }).click()
    await expect(part.getByRole('listitem')).toContainText('Last used on')
    await part.getByRole('button', { name: 'Remove My laptop' }).click()
    await page.getByRole('button', { name: 'Remove passkey' }).click()
    await expect(part.getByText('You have no passkeys yet.')).toBeVisible()

    await signOut(page)
    await page.getByRole('button', { name: 'Use a passkey' }).click()
    await expect(page.getByRole('alert')).toBeVisible()
  })
})

test('the account page works on a phone', async ({ page, podnest }) => {
  await page.setViewportSize({ width: 360, height: 740 })
  await account(page, podnest)
  await region(page, 'Two-factor codes').getByRole('button', { name: 'Switch on' }).click()
  await expect(page.getByRole('img', { name: /QR code/ })).toBeVisible()
  const wide = await page.evaluate(() => document.documentElement.scrollWidth)
  expect(wide).toBeLessThanOrEqual(360)
})
