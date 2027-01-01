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
  const part = region(page, 'How you sign in')
  await part.getByRole('button', { name: 'Switch on' }).click()
  const form = page.getByRole('dialog', { name: 'Switch two-factor codes on' })
  await expect(form.getByRole('img', { name: /QR code/ })).toBeVisible()
  const key = await form.locator('code').innerText()
  await form.getByLabel('Code', { exact: true }).fill('000000')
  await form.getByRole('button', { name: 'Switch on' }).click()
  await expect(form.locator('.text-failed')).toBeVisible()
  await form.getByLabel('Code', { exact: true }).fill(codeOf(key))
  await form.getByRole('button', { name: 'Switch on' }).click()
  const codes = region(page, 'Your recovery codes')
  await expect(codes.getByRole('listitem')).toHaveCount(10)
  const recovery = await codes.getByRole('listitem').allInnerTexts()
  // They are shown only once, so nothing but the button closes them.
  await page.keyboard.press('Escape')
  await page.keyboard.press('Escape')
  await expect(codes).toBeVisible()
  await codes.getByRole('button', { name: 'I saved it' }).click()
  await expect(codes).toHaveCount(0)
  await expect(page.locator('body')).not.toContainText(recovery[0]!)
  await expect(part.getByText('On', { exact: true })).toBeVisible()
  return { key, recovery }
}

const signOut = (page: Page) =>
  page.getByRole('complementary').getByRole('button', { name: 'Sign out' }).click()

test('the password is changed', async ({ page, podnest }) => {
  await account(page, podnest)
  const part = region(page, 'How you sign in')
  await part.getByRole('button', { name: 'Change password' }).click()
  const form = page.getByRole('dialog')
  await form.getByLabel('Current password').fill('not my password')
  await form.getByLabel('New password').fill('another long password')
  await form.getByRole('button', { name: 'Save new password' }).click()
  await expect(form.getByText('This is not your current password.')).toBeVisible()
  await form.getByLabel('Current password').fill(owner.password)
  await form.getByRole('button', { name: 'Save new password' }).click()
  await expect(part.getByText('Your password was changed.')).toBeVisible()
  await expect(form).toHaveCount(0)

  await signOut(page)
  await signIn(page)
  await expect(page.getByText('The email or the password is wrong.')).toBeVisible()
  await signIn(page, 'another long password')
  await expect(page.getByRole('heading', { name: 'Projects' })).toBeVisible()
})

test('a team requires codes of everyone, and nobody is locked out', async ({
  page,
  podnest,
  browser,
}) => {
  await setUp(page, podnest)
  const { teams } = await (await page.request.get(`${podnest.url}/api/v1/me`)).json()
  const team = `${podnest.url}/teams/${teams[0].id}`
  const invite = await page.request.post(`${podnest.url}/api/v1/invites`, {
    headers: { origin: podnest.url },
    data: { team_id: teams[0].id, email: 'bob@example.com', role_id: 'role_admin' },
  })
  const link = (await invite.json()).url
  const bob = await (await browser.newContext()).newPage()
  await bob.goto(`${podnest.url}${link}`)
  await bob.getByLabel('Your name').fill('Bob')
  await bob.getByLabel('Password').fill('a long enough password')
  await bob.getByRole('button', { name: 'Create account and join' }).click()
  await expect(bob.getByRole('heading', { name: 'Projects' })).toBeVisible()
  const notice = region(bob, 'Two-factor codes needed')
  await expect(notice).toHaveCount(0)

  // The Owner needs codes first.
  await page.goto(`${team}/settings`)
  const rule = region(page, 'Two-factor codes for everyone')
  await expect(rule.getByRole('button', { name: 'Require codes' })).toBeDisabled()
  await rule.getByRole('link', { name: 'your own account' }).click()
  const { key } = await switchOn(page)
  await page.goto(`${team}/settings`)
  await rule.getByRole('button', { name: 'Require codes' }).click()
  const ask = page.getByRole('dialog')
  await expect(ask).toContainText('These people have no codes.')
  await expect(ask).toContainText('Bob')
  await ask.getByRole('button', { name: 'Require codes from everyone' }).click()
  // Everyone with codes signs in again, the Owner too, and comes back to the same page.
  await signIn(page)
  await page.getByLabel('Two-factor code').fill(codeOf(key, 1))
  await page.getByRole('button', { name: 'Continue' }).click()
  await expect(rule).toContainText('Still without codes: Bob')

  // Bob is told why the team is gone, and gets it back.
  await bob.goto(team)
  await expect(notice).toContainText('requires two-factor codes')
  await notice.getByRole('link', { name: 'Set up codes' }).click()
  await switchOn(bob)
  await expect(notice).toHaveCount(0)
  await bob.goto(team)
  await expect(bob.getByRole('link', { name: 'Members' })).toBeVisible()
  await page.reload()
  await expect(rule).not.toContainText('Bob')

  // The last Owner switches theirs off, for a new phone, and is not locked out.
  await page.goto(`${podnest.url}/account`)
  await region(page, 'How you sign in').getByRole('button', { name: 'Switch off' }).click()
  await expect(ask).toContainText('requires codes. You and your API keys cannot reach it')
  await ask.getByRole('button', { name: 'Switch off codes' }).click()
  await expect(region(page, 'Two-factor codes needed')).toBeVisible()
  await signOut(page)
  await signIn(page)
  await region(page, 'Two-factor codes needed').getByRole('link').click()
  await switchOn(page)
  await page.goto(`${team}/settings`)
  await rule.getByRole('button', { name: 'Stop requiring codes' }).click()
  await ask.getByRole('button', { name: 'Stop requiring codes' }).click()
  await expect(rule.getByRole('button', { name: 'Require codes' })).toBeEnabled()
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
  const part = region(page, 'How you sign in')
  await part.getByRole('button', { name: 'Make new recovery codes' }).click()
  await page.getByRole('button', { name: 'Make new codes' }).click()
  const codes = region(page, 'Your recovery codes')
  await expect(codes.getByRole('listitem')).toHaveCount(10)
  await expect(codes).not.toContainText(recovery[1]!)
  await codes.getByRole('button', { name: 'I saved it' }).click()
  await part.getByRole('button', { name: 'Switch off' }).click()
  await page.getByRole('button', { name: 'Switch off codes' }).click()
  await expect(part.getByText('Off', { exact: true })).toBeVisible()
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
  const part = region(page, 'How you sign in')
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
  await expect(part.getByRole('row')).toHaveCount(3)
  await expect(part.getByText('This browser')).toHaveCount(1)
  await part.getByRole('button', { name: /^Sign out (Chrome|Firefox|Safari) on / }).click()
  await expect(part.getByRole('row')).toHaveCount(2)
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
  await region(page, 'Other accounts').getByRole('button', { name: 'Connect Acme' }).click()
  const dialog = page.getByRole('dialog', { name: 'Show that it is you' })
  await dialog.getByRole('button', { name: 'Use company login' }).click()
  await dialog.getByRole('link', { name: 'Continue with Acme' }).click()
  await expect(page).toHaveURL(/problem=unavailable$/)
  await page.waitForLoadState('networkidle')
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
  await page.waitForLoadState('networkidle')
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

  test('a passkey is added, used to sign in, and removed', async ({
    browserName,
    page,
    podnest,
  }) => {
    test.skip(browserName !== 'chromium', 'only Chromium can play a passkey')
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
    // Not `context.credentials` of Playwright, whose passkeys the server refuses in every browser.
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
    await expect(part.getByRole('listitem')).toContainText('Last used just now')
    await part.getByRole('button', { name: 'Remove My laptop' }).click()
    await page.getByRole('button', { name: 'Remove passkey' }).click()
    await expect(part.getByText('You have no passkeys yet.')).toBeVisible()

    await signOut(page)
    await page.getByRole('button', { name: 'Use a passkey' }).click()
    await expect(page.getByRole('alert')).toBeVisible()
  })
})

test('the account page works on a phone', async ({ page, podnest }) => {
  await account(page, podnest)
  await page.setViewportSize({ width: 360, height: 740 })
  await region(page, 'How you sign in').getByRole('button', { name: 'Switch on' }).click()
  await expect(page.getByRole('img', { name: /QR code/ })).toBeVisible()
  const wide = await page.evaluate(() => document.documentElement.scrollWidth)
  expect(wide).toBeLessThanOrEqual(360)
})

test.describe('other accounts', () => {
  test.use({ domain: 'podnest.localhost' })

  /** Lets people sign in with GitLab, as the Owner does in the settings. */
  async function withGitLab(page: Page, podnest: Podnest) {
    const saved = await page.request.put(`${podnest.url}/api/v1/sign-in-providers/gitlab`, {
      headers: { origin: podnest.url },
      data: { settings: { client_id: 'podnest', client_secret: 'do-not-show-this' } },
    })
    expect(saved.ok(), await saved.text()).toBe(true)
  }

  test('someone connects GitLab, and signs in with it and a code', async ({ page, podnest }) => {
    await account(page, podnest)
    await withGitLab(page, podnest)
    const { recovery } = await switchOn(page)
    await page.reload()
    const asked: string[] = []
    await page.route('https://gitlab.com/**', (route) => {
      asked.push(route.request().url())
      return route.fulfill({ contentType: 'text/html', body: '<h1>GitLab</h1>' })
    })
    const part = region(page, 'Other accounts')
    await expect(part.getByText('You have not connected an account yet.')).toBeVisible()
    await part.getByRole('button', { name: 'Connect GitLab' }).click()
    await expect(page.getByRole('heading', { name: 'GitLab' })).toBeVisible()
    expect(new URL(asked[0]!).pathname).toBe('/oauth/authorize')

    await page.goto(`${podnest.url}/account`)
    await signOut(page)
    await page.goto(`${podnest.url}/sign-in?next=/teams`)
    const link = page.getByRole('link', { name: 'Continue with GitLab' })
    const start = await link.getAttribute('href')
    const answer = await page.request.get(`${podnest.url}${start}`, { maxRedirects: 0 })
    expect(answer.headers().location).toContain('https://gitlab.com/oauth/authorize')

    // GitLab is not asked in this test, so the ticket is the one that a password gives.
    await page.route('**/sign-in/with/gitlab/start', async (route) => {
      const first = await page.request.post(`${podnest.url}/api/v1/sign-in`, {
        headers: { origin: podnest.url },
        data: { email: owner.email, password: owner.password },
      })
      const { ticket } = await first.json()
      const to = `/sign-in#ticket=${encodeURIComponent(ticket)}`
      await route.fulfill({
        contentType: 'text/html',
        body: `<script>location.replace(${JSON.stringify(to)})</script>`,
      })
    })
    await link.click()
    await page.getByLabel('Two-factor code').fill(recovery[0]!)
    expect(page.url()).toBe(`${podnest.url}/sign-in`)
    await page.getByRole('button', { name: 'Continue' }).click()
    await expect(page).toHaveURL(`${podnest.url}/teams`)
  })

  test('a login page that is a script is never opened', async ({ page, podnest }) => {
    await setUp(page, podnest)
    await withGitLab(page, podnest)
    const url = "javascript:document.title='stolen';void 0"
    await page.route('**/api/v1/me/linked-accounts', (route) =>
      route.request().method() === 'POST' ? route.fulfill({ json: { url } }) : route.fallback(),
    )
    // A company login can have the same name, and then both stay.
    await page.route('**/api/v1/sso/find?*', (route) =>
      route.fulfill({ json: [{ id: 'sso_1', name: 'GitLab' }] }),
    )
    await page.goto(`${podnest.url}/account`)
    const buttons = page.getByRole('button', { name: 'Connect GitLab' })
    await expect(buttons).toHaveCount(2)
    await buttons.nth(1).click()
    await expect(page.getByRole('main').getByRole('alert')).toContainText('is not a web address')
    await expect(page).not.toHaveTitle('stolen')
  })

  test('an account is disconnected, and one that ended says so', async ({ page, podnest }) => {
    await setUp(page, podnest)
    await withGitLab(page, podnest)
    let items = [
      { id: 'lnk_1', name: 'GitLab', works: true },
      { id: 'lnk_2', name: 'GitHub', works: false },
    ]
    await page.route('**/api/v1/me/linked-accounts', (route) =>
      route.fulfill({ json: { items, next: null } }),
    )
    await page.route('**/api/v1/me/linked-accounts/lnk_1', (route) => {
      expect(route.request().method()).toBe('DELETE')
      items = items.slice(1)
      return route.fulfill({ json: { id: 'lnk_1', audit_event_id: 'evt_1' } })
    })
    await page.goto(`${podnest.url}/account`)
    const part = region(page, 'Other accounts')
    await expect(part.getByRole('listitem')).toHaveCount(2)
    await expect(part.getByRole('listitem').nth(1)).toContainText('does not work any more')
    await expect(part.getByRole('button', { name: 'Connect GitLab', exact: true })).toHaveCount(0)
    await part.getByRole('button', { name: 'Disconnect GitLab' }).click()
    await page.getByRole('button', { name: 'Disconnect account' }).click()
    await expect(part.getByRole('listitem')).toHaveCount(1)
    await expect(part.getByRole('button', { name: 'Connect GitLab', exact: true })).toBeVisible()
  })
})
