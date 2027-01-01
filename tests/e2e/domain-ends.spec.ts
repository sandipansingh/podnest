import { expect, setUp, test } from './podnest.ts'

const DAY = 86_400_000

test('a team switches the warnings on, and sees what ends first', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await page.goto(`${podnest.url}/domain-registrations`)
  await page.getByRole('button', { name: /^Switch the warnings of .* on$/ }).click()
  const ask = page.getByRole('dialog')
  // People must know it before they agree.
  await expect(ask).toContainText('The registry sees the name of the domain')
  await ask.getByRole('button', { name: 'Switch it on' }).click()
  await expect(page.getByText('No app has a domain of its own yet.')).toBeVisible()

  // There is no engine that could ask a registry.
  await page.route('**/api/v1/domain-registrations', async (route) => {
    const answer = await (await route.fetch()).json()
    const team_id = answer.teams[0].id
    const one = { team_id, state: 'known', asked_at: Date.now() }
    const ends = (days: number) => Date.now() + days * DAY + 60_000
    const domains = [
      { ...one, name: 'shop.com', hosts: ['shop.com', 'www.shop.com'], ends_at: ends(5) },
      { ...one, name: 'blog.org', hosts: ['blog.org'], ends_at: ends(200) },
      { ...one, name: 'firma.de', hosts: ['app.firma.de'], state: 'silent', ends_at: null },
    ]
    await route.fulfill({ json: { ...answer, domains } })
  })
  await page.reload()
  const row = (name: string) => page.getByRole('row').filter({ hasText: name })
  await expect(row('shop.com')).toContainText('5 days left')
  await expect(row('blog.org')).toContainText('200 days left')
  await expect(row('firma.de')).toContainText('does not tell')

  await page.getByRole('button', { name: /^Switch the warnings of .* off$/ }).click()
  await page.getByRole('dialog').getByRole('button', { name: 'Switch it off' }).click()
  await expect(page.getByText('Nobody is warned, and no registry is asked.')).toBeVisible()
})
