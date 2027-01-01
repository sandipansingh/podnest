import { expect, openSettings, setUp, test } from './podnest.ts'

test('an account is saved, changed, deleted and brought back, and its token stays hidden', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  await openSettings(page, 'Connections')
  await page.getByRole('button', { name: 'New connection' }).click()
  await page.getByLabel('Provider').selectOption('git/gitea')
  await page.getByLabel('Name', { exact: true }).fill('Our Gitea')
  const address = page.getByRole('textbox', { name: /address/i })
  const token = page.getByLabel(/token/i)
  await address.fill('https://git.example.com')
  await token.fill('very secret')
  await page.getByRole('button', { name: 'Save connection' }).click()
  const webhook = page.getByText(/\/api\/v1\/hooks\/git\/con_/)
  await expect(webhook).toContainText(podnest.url)
  const shown = await webhook.textContent()
  await expect(page.getByText('To deploy on a push, save a secret here first.')).toBeVisible()
  // Podnest can add it there by itself. The Git host is played here.
  await page.route(/\/connections\/[^/]+\/repos/, (route) =>
    route.fulfill({ json: { items: [{ name: 'acme/shop', default_branch: 'main' }], next: null } }),
  )
  let asked: unknown
  await page.route(/\/connections\/[^/]+\/webhooks/, (route) => {
    asked = route.request().postDataJSON()
    return route.fulfill({ json: { id: 'con_1', created: true, audit_event_id: 'aud_1' } })
  })
  await page.getByRole('button', { name: 'Create the webhook for me' }).click()
  await page.getByLabel('Repository').selectOption('acme/shop')
  await page.getByRole('button', { name: 'Create webhook' }).click()
  await expect(page.getByText('The webhook of acme/shop is ready.')).toBeVisible()
  expect(asked).toEqual({ repo: 'acme/shop' })
  await page.getByRole('button', { name: 'Done' }).click()
  await expect(page.getByText('Our Gitea', { exact: true })).toBeVisible()
  await expect(page.getByText('Not used yet')).toBeVisible()

  // The provider is not asked for real here.
  const problem = 'Gitea does not accept the token.'
  await page.route(/\/connections\/[^/]+\/test$/, (route) =>
    route.fulfill({ json: { ok: false, problem } }),
  )
  await page.getByRole('button', { name: 'Test Our Gitea' }).click()
  const tested = page.getByRole('dialog', { name: 'Test Our Gitea' })
  await expect(tested.getByText('Does not work')).toBeVisible()
  await expect(tested.getByText(problem)).toBeVisible()
  await tested.getByRole('button', { name: 'Close' }).last().click()

  // A saved token must not be sent to a new address.
  await page.getByRole('button', { name: 'Change Our Gitea' }).click()
  await expect(webhook).toHaveText(shown!)
  await expect(token).toHaveValue('')
  await address.fill('https://git2.example.com')
  await expect(page.getByText(/Fill it in again/)).toBeVisible()
  await token.fill('very secret')
  // Also on a slow line the form never opens again with the old address.
  const list = /\/connections(\?|$)/
  await page.route(list, async (route) => {
    if (route.request().method() === 'GET') await new Promise((done) => setTimeout(done, 1500))
    await route.continue()
  })
  await page.getByRole('button', { name: 'Save', exact: true }).click()
  await page.getByRole('button', { name: 'Change Our Gitea' }).click()
  await expect(address).toHaveValue('https://git2.example.com')
  await page.unroute(list)
  await page.getByRole('button', { name: 'Cancel' }).click()

  await page.getByRole('button', { name: 'Delete Our Gitea' }).click()
  const question = page.getByRole('dialog', { name: 'Delete the connection Our Gitea?' })
  await expect(question.getByRole('button', { name: 'Delete connection' })).toBeEnabled()
  await question.getByRole('button', { name: 'Cancel' }).click()

  // What the plan warns about is there before the person decides.
  const plans = /\/connections\/[^/]+\?plan=true/
  await page.route(plans, async (route) => {
    const response = await route.fetch()
    const json = await response.json()
    json.change.warnings.push('Podnest made 1 DNS record through this connection.')
    await route.fulfill({ response, json })
  })
  await page.getByRole('button', { name: 'Delete Our Gitea' }).click()
  await expect(question.getByText('Podnest made 1 DNS record')).toBeVisible()
  await page.unroute(plans)
  await question.getByRole('button', { name: 'Delete connection' }).click()
  await expect(page.getByText('There are no connections yet.')).toBeVisible()
  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(page.getByText('Our Gitea', { exact: true })).toBeVisible()
})
