import type { Page } from '@playwright/test'
import { expect, setUp, test, type Podnest } from './podnest.ts'

const region = (page: Page, name: string) => page.getByRole('region', { name, exact: true })

/** Opens the company login of the first team, and gives the team's ID. */
async function open(page: Page, podnest: Podnest) {
  await setUp(page, podnest)
  const me = await page.request.get(`${podnest.url}/api/v1/me`)
  const { id } = (await me.json()).teams[0]
  await page.goto(`${podnest.url}/teams/${id}/company-login`)
  await expect(region(page, 'Company login')).toBeVisible()
  return id as string
}

async function addAcme(page: Page) {
  const logins = region(page, 'Company login')
  await page.getByRole('button', { name: 'Add company login' }).click()
  const form = page.getByRole('dialog')
  await form.getByLabel('Name').fill('Acme')
  await form.getByLabel('Email domains').fill('acme.com, example.com')
  await form.getByLabel('Issuer').fill('https://login.acme.com')
  await form.getByLabel('Client ID').fill('podnest')
  await form.getByLabel('Client secret').fill('do-not-show-this')
  await form.getByRole('button', { name: 'Add company login' }).click()
  await expect(logins.getByRole('heading', { name: 'Acme', exact: true })).toBeVisible()
  return logins
}

test('a company login is added, changed, switched off and deleted', async ({ page, podnest }) => {
  await open(page, podnest)
  const logins = await addAcme(page)
  const form = page.getByRole('dialog')
  await expect(logins.getByText('OpenID Connect for acme.com, example.com')).toBeVisible()
  await expect(logins.getByText('On', { exact: true })).toBeVisible()

  await logins.getByRole('button', { name: 'Change Acme' }).click()
  await expect(form.getByLabel('Client secret')).toHaveValue('')
  await expect(page.locator('body')).not.toContainText('do-not-show-this')
  await form.getByLabel('Issuer').fill('https://other.example')
  await form.getByRole('button', { name: 'Save company login' }).click()
  // Otherwise the saved secret could be sent to somebody else.
  await expect(form.getByText('Enter the client secret again')).toBeVisible()
  await form.getByLabel('Issuer').fill('https://login.acme.com')
  await form.getByLabel('Name').fill('Acme Inc')
  await form.getByRole('button', { name: 'Save company login' }).click()
  await expect(logins.getByRole('heading', { name: 'Acme Inc', exact: true })).toBeVisible()

  // New people need an invite, unless the owner picks a role for them.
  await logins.getByRole('button', { name: 'Change Acme Inc' }).click()
  const newPeople = form.getByLabel('People who are new here')
  await expect(newPeople).toHaveValue('')
  await expect(newPeople.getByRole('option', { name: 'Join as Owner' })).toHaveCount(0)
  await newPeople.selectOption({ label: 'Join as Member' })
  await form.getByRole('button', { name: 'Save company login' }).click()
  await expect(logins.getByText('New people join as Member')).toBeVisible()
  await logins.getByRole('button', { name: 'Change Acme Inc' }).click()
  await form.getByLabel('Email domains').fill('gmail.com')
  await form.getByRole('button', { name: 'Save company login' }).click()
  await expect(form.getByText('Anybody can get an email at gmail.com')).toBeVisible()
  await newPeople.selectOption({ label: 'Need an invite' })
  await form.getByLabel('Email domains').fill('acme.com')
  await form.getByRole('button', { name: 'Save company login' }).click()
  await expect(logins.getByText('New people join as')).toHaveCount(0)

  await logins.getByRole('button', { name: 'Switch Acme Inc off' }).click()
  await page.getByRole('dialog').getByRole('button', { name: 'Switch off' }).click()
  await expect(logins.getByText('Off', { exact: true })).toBeVisible()
  await logins.getByRole('button', { name: 'Switch Acme Inc on' }).click()
  await expect(logins.getByText('On', { exact: true })).toBeVisible()

  await logins.getByRole('button', { name: 'Delete Acme Inc' }).click()
  await page.getByRole('dialog').getByRole('button', { name: 'Delete company login' }).click()
  await expect(logins.getByText('There is no company login yet.')).toBeVisible()
  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(logins.getByRole('heading', { name: 'Acme Inc', exact: true })).toBeVisible()
})

test('the sign-in page shows a company login if the owner wants that', async ({
  page,
  podnest,
}) => {
  await open(page, podnest)
  const logins = await addAcme(page)
  const form = page.getByRole('dialog')
  const visitor = await page.context().browser()!.newPage()
  const button = visitor.getByRole('link', { name: 'Continue with Acme' })
  await visitor.goto(`${podnest.url}/sign-in`)
  await expect(visitor.getByRole('button', { name: 'Use company login' })).toBeVisible()
  await expect(button).toHaveCount(0)

  await logins.getByRole('button', { name: 'Change Acme' }).click()
  const check = form.getByLabel('Show it on the sign-in page')
  await expect(check).not.toBeChecked()
  await check.check()
  await form.getByRole('button', { name: 'Save company login' }).click()
  await expect(logins.getByText('Everybody sees it on the sign-in page')).toBeVisible()

  await visitor.reload()
  await expect(button).toHaveAttribute('href', /^\/api\/v1\/sso\/sso_[^/]+\/start$/)
  await visitor.getByLabel('Email').fill('ada@example.com')
  await visitor.getByRole('button', { name: 'Use company login' }).click()
  await expect(visitor.getByRole('button', { name: 'Use another email' })).toBeVisible()
  await expect(button).toHaveCount(1)
  await visitor.close()
})

test('a SAML login first asks for the metadata', async ({ page, podnest }) => {
  await open(page, podnest)
  const logins = region(page, 'Company login')
  await page.getByRole('button', { name: 'Add company login' }).click()
  const form = page.getByRole('dialog')
  await form.getByLabel('Kind').selectOption({ label: 'SAML' })
  await form.getByLabel('Name').fill('Acme')
  await form.getByLabel('Email domains').fill('acme.com')
  await form.getByRole('button', { name: 'Add company login' }).click()
  await expect(logins.getByText('Needs the metadata of your provider')).toBeVisible()
  await expect(logins.getByRole('button', { name: 'Connect my account' })).toHaveCount(0)
  await logins.getByRole('button', { name: 'Change Acme' }).click()
  await form.getByLabel('Certificates').fill('not a certificate')
  await form.getByRole('button', { name: 'Save company login' }).click()
  await expect(form.getByText('This is not a certificate.')).toBeVisible()
})

test('only company login needs one that works', async ({ page, podnest }) => {
  await open(page, podnest)
  const rule = region(page, 'Company login only')
  const question = page.getByRole('dialog')
  await rule.getByRole('button', { name: 'Allow only company login' }).click()
  await question.getByRole('button', { name: 'Allow only company login' }).click()
  await expect(question.getByRole('alert')).toContainText('Set up a company login first.')
  await question.getByRole('button', { name: 'Cancel' }).click()

  await addAcme(page)
  await rule.getByRole('button', { name: 'Allow only company login' }).click()
  await question.getByRole('button', { name: 'Allow only company login' }).click()
  await expect(rule.getByText('must use the company login')).toBeVisible()
  await rule.getByRole('button', { name: 'Allow other ways to sign in' }).click()
  await question.getByRole('button', { name: 'Allow other ways' }).click()
  await expect(rule.getByText('can also sign in with a password')).toBeVisible()
})

test('the provider sends a group, and an Owner picks its role', async ({ page, podnest }) => {
  await open(page, podnest)
  const sync = region(page, 'User sync (SCIM)')
  await expect(sync.getByLabel('Address for your provider', { exact: true })).toHaveValue(
    `${podnest.url}/api/v1/scim/v2`,
  )
  await sync.getByRole('button', { name: 'New token' }).click()
  const token = await page.getByLabel('SCIM token', { exact: true }).inputValue()
  await page.getByRole('button', { name: 'I saved it' }).click()

  const sent = await fetch(`${podnest.url}/api/v1/scim/v2/Groups`, {
    method: 'POST',
    headers: { authorization: `Bearer ${token}`, 'content-type': 'application/scim+json' },
    body: JSON.stringify({
      schemas: ['urn:ietf:params:scim:schemas:core:2.0:Group'],
      displayName: 'Developers',
    }),
  })
  expect(sent.status, await sent.text()).toBe(201)

  await page.reload()
  const groups = region(page, 'Groups of your company')
  const role = groups.getByLabel('Role of Developers')
  await expect(role.getByRole('option')).toHaveText(['No role', 'Admin', 'Member'])
  await role.selectOption({ label: 'Admin' })
  const question = page.getByRole('dialog', { name: 'Change the role of the group Developers?' })
  await expect(question.getByText('From “No role” to “Admin”, at once for 0 people.')).toBeVisible()
  await question.getByRole('button', { name: 'Cancel' }).click()
  await expect(role).toHaveValue('')
  await role.selectOption({ label: 'Admin' })
  await question.getByRole('button', { name: 'Change role' }).click()
  await expect(role).toHaveValue('role_admin')

  await sync.getByRole('button', { name: /^Delete the token/ }).click()
  await page.getByRole('dialog').getByRole('button', { name: 'Delete token' }).click()
  await expect(sync.getByText('There is no token, so nothing is synced.')).toBeVisible()
  const refused = await fetch(`${podnest.url}/api/v1/scim/v2/Groups`, {
    headers: { authorization: `Bearer ${token}` },
  })
  expect(refused.status).toBe(401)
})

test('a login page that is a script is never opened', async ({ page, podnest }) => {
  await open(page, podnest)
  const logins = await addAcme(page)
  // Whoever owns the team chooses the provider, and the provider names its login page.
  const url = "javascript:document.title='stolen';void 0"
  await page.route('**/api/v1/sso/*/link', (route) => route.fulfill({ json: { url } }))

  await logins.getByRole('button', { name: 'Connect my account to Acme' }).click()
  await expect(logins.getByRole('alert')).toContainText('is not a web address')
  await expect(page).not.toHaveTitle('stolen')

  await page.route('**/api/v1/sso/find?*', (route) =>
    route.fulfill({ json: [{ id: 'sso_1', name: 'Acme' }] }),
  )
  await page.goto(`${podnest.url}/account`)
  await page.getByRole('button', { name: 'Connect Acme' }).click()
  await expect(page.getByRole('main').getByRole('alert')).toContainText('is not a web address')
  await expect(page).not.toHaveTitle('stolen')
})
