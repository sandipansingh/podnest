import { expect, owner, setUp, signIn, test } from './podnest.ts'

const ACCEPTED = { status: 202, body: '' }

test('someone changes their name, and takes it back', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await page.goto(`${podnest.url}/account`)
  const you = page.getByRole('region', { name: 'You', exact: true })
  await you.getByRole('button', { name: 'Change name' }).click()
  const form = page.getByRole('dialog')
  await form.getByLabel('Name', { exact: true }).fill('Ada Lovelace')
  await form.getByRole('button', { name: 'Save' }).click()
  await expect(you.getByText('Ada Lovelace')).toBeVisible()
  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(you.getByText(owner.name, { exact: true })).toBeVisible()
})

test('without an email connection the page says who can help', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await page.goto(`${podnest.url}/account`)
  await page.getByRole('button', { name: 'Change email' }).click()
  const form = page.getByRole('dialog')
  await form.getByLabel('New email').fill('new@example.com')
  await form.getByRole('button', { name: 'Send a code' }).click()
  await expect(form.getByText('An Owner can switch it on in the settings')).toBeVisible()

  await page.goto(`${podnest.url}/settings/sign-in`)
  const mail = page.getByRole('region', { name: 'Emails about accounts' }).first()
  await expect(mail.getByText('There is no email connection yet.')).toBeVisible()
  await mail.getByRole('link', { name: 'Add one' }).click()
  await expect(page.getByRole('heading', { name: 'Where alerts go' })).toBeVisible()

  await page.context().clearCookies()
  await page.goto(`${podnest.url}/sign-in`)
  await expect(page.getByLabel('Password', { exact: true })).toBeVisible()
  await expect(page.getByRole('link', { name: 'Forgot password?' })).toHaveCount(0)
  await page.goto(`${podnest.url}/sign-in/forgot-password`)
  await expect(page.getByText('podnest-admin')).toBeVisible()
})

/** The program refuses mail servers on this machine, so the emails are played here. */
test('an email changes with the code that was sent to it', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const ask = { id: 'usr_1', ticket: 'sealed', audit_event_id: 'evt_1' }
  await page.route('**/api/v1/me/email', (route) => route.fulfill({ json: ask }))
  const sent: unknown[] = []
  await page.route('**/api/v1/me/email/confirm', async (route) => {
    const body = route.request().postDataJSON() as { code: string }
    sent.push(body)
    if (body.code === 'ABCD-2345') return route.fulfill({ json: { ...ask, ticket: undefined } })
    const error = { code: 'invalid', message: 'This is not the code from the email.', field: 'code' }
    return route.fulfill({ status: 400, json: { error } })
  })
  await page.goto(`${podnest.url}/account`)
  await page.getByRole('button', { name: 'Change email' }).click()
  const form = page.getByRole('dialog')
  await form.getByLabel('New email').fill('new@example.com')
  await form.getByRole('button', { name: 'Send a code' }).click()
  await expect(form.getByText('We sent an email to new@example.com.')).toBeVisible()
  const code = form.getByLabel('Code', { exact: true })
  await expect(code).toBeFocused()
  await expect(code).toHaveValue('')
  await code.fill('WRONG')
  await form.getByRole('button', { name: 'Change email' }).click()
  await expect(form.getByText('This is not the code from the email.')).toBeVisible()
  await code.fill('ABCD-2345')
  await form.getByRole('button', { name: 'Change email' }).click()
  await expect(form).toHaveCount(0)
  expect(sent.at(-1)).toEqual({ ticket: 'sealed', code: 'ABCD-2345' })
})

test('an Owner chooses which connection writes to people', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const connection = (server: string, mark: string) => {
    const settings = [
      { name: 'Server', value: server },
      { name: 'From', value: 'Podnest <podnest@example.com>' },
    ]
    return { id: 'ntf_1', name: 'Post office', settings, mark }
  }
  let choices = [connection('mail.example.com', 'one')]
  let saved: object = { state: 'changed', target_id: 'ntf_1', choices }
  await page.route('**/api/v1/account-mail', async (route) => {
    if (route.request().method() === 'GET') return route.fulfill({ json: saved })
    const body = route.request().postDataJSON() as { target_id: string | null; mark?: string }
    const { target_id } = body
    if (target_id && body.mark !== choices[0]?.mark) {
      const error = { code: 'conflict', message: 'This connection was changed in the meantime.' }
      return route.fulfill({ status: 409, json: { error } })
    }
    saved = { state: target_id ? 'on' : 'off', target_id, choices }
    return route.fulfill({ json: { target_id, audit_event_id: 'evt_1' } })
  })
  await page.goto(`${podnest.url}/settings/sign-in`)
  const mail = page.getByRole('region', { name: 'Emails about accounts' }).first()
  await expect(mail.getByText('Post office was changed since you chose it')).toBeVisible()
  await mail.getByRole('button', { name: 'Choose' }).click()
  const form = page.getByRole('dialog')
  await expect(form.getByText('can set new passwords for the people')).toBeVisible()
  await expect(form.getByText('mail.example.com', { exact: true })).toBeVisible()
  // Somebody changes the connection while the Owner looks at it.
  choices = [connection('elsewhere.example.net', 'two')]
  saved = { ...saved, choices }
  await form.getByRole('button', { name: 'Use it' }).click()
  await expect(form.getByText('changed in the meantime')).toBeVisible()
  await expect(form.getByText('elsewhere.example.net')).toBeVisible()
  await form.getByRole('button', { name: 'Use it' }).click()
  await expect(mail.getByText('Sent with Post office.')).toBeVisible()
  await mail.getByRole('button', { name: 'Switch off' }).click()
  await expect(mail.getByText('Off', { exact: true })).toBeVisible()
})

test('an Owner chooses how long a sign-in lasts', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await page.goto(`${podnest.url}/settings/sign-in`)
  const length = page.getByRole('list', { name: 'How long a sign-in lasts' })
  await expect(length.getByText('30 days')).toBeVisible()
  await length.getByRole('button', { name: 'Change' }).click()
  const form = page.getByRole('dialog')
  await form.getByLabel('People stay signed in for').selectOption('7 days')
  await form.getByRole('button', { name: 'Save' }).click()
  await expect(length.getByText('7 days')).toBeVisible()
  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(length.getByText('30 days')).toBeVisible()
})

test('a forgotten password is replaced with the link', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await page.context().clearCookies()
  const asked: unknown[] = []
  await page.route('**/api/v1/sign-in/forgot-password', async (route) => {
    if (route.request().method() === 'GET') return route.fulfill({ json: { available: true } })
    asked.push(route.request().postDataJSON())
    return route.fulfill(ACCEPTED)
  })
  await page.goto(`${podnest.url}/sign-in`)
  await page.getByRole('link', { name: 'Forgot password?' }).click()
  await page.getByLabel('Email').fill(owner.email)
  await page.getByRole('button', { name: 'Send the link' }).click()
  await expect(page.getByRole('heading', { name: 'Look in your mailbox' })).toBeVisible()
  // It does not say whether there is an account.
  await expect(page.getByText(`If ${owner.email} has an account here`)).toBeVisible()
  expect(asked).toEqual([{ email: owner.email }])

  const tickets: unknown[] = []
  await page.route('**/api/v1/sign-in/new-password', async (route) => {
    tickets.push((route.request().postDataJSON() as { ticket: string }).ticket)
    return route.fulfill({ status: 204 })
  })
  await page.goto(`${podnest.url}/sign-in/new-password#ticket=v1%3Aa%2Bb%2Fc%3D`)
  await expect(page).toHaveURL(`${podnest.url}/sign-in/new-password`)
  await page.getByLabel('New password').fill('a brand new password')
  await page.getByRole('button', { name: 'Save new password' }).click()
  await expect(page.getByRole('heading', { name: 'Your password was changed' })).toBeVisible()
  expect(tickets).toEqual(['v1:a+b/c='])
  await page.getByRole('link', { name: 'Sign in', exact: true }).click()
  await signIn(page)
  await expect(page.getByRole('heading', { name: 'Projects' })).toBeVisible()
})

test('a link that the server does not know leads to a new one', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await page.context().clearCookies()
  await page.goto(`${podnest.url}/sign-in/new-password#ticket=made-up`)
  await page.getByLabel('New password').fill('a brand new password')
  await page.getByRole('button', { name: 'Save new password' }).click()
  await expect(page.getByRole('alert')).toContainText('This link is too old')
  await page.getByRole('link', { name: 'Ask for a new link' }).click()
  await expect(page.getByRole('heading', { name: 'Forgot password' })).toBeVisible()
})

test('the pages for a forgotten password work on a phone', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await page.setViewportSize({ width: 390, height: 844 })
  await page.route('**/api/v1/sign-in/forgot-password', (route) =>
    route.fulfill({ json: { available: true } }),
  )
  for (const path of ['/sign-in/forgot-password', '/sign-in/new-password#ticket=x', '/account']) {
    await page.goto(podnest.url + path)
    await expect(page.getByRole('heading', { level: 1 })).toBeVisible()
    const wide = await page.evaluate(() => document.documentElement.scrollWidth)
    expect(wide, path).toBeLessThanOrEqual(390)
  }
})
