import { expect, openSettings, setUp, test } from './podnest.ts'

test('the settings have their own menu, with a way back', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const main = page.getByRole('navigation', { name: 'Main' })
  await expect(main.getByRole('link', { name: 'Projects' })).toHaveAttribute('aria-current', 'page')
  await openSettings(page, 'Teams')
  await expect(page.getByRole('heading', { name: 'Teams', level: 1 })).toBeVisible()
  await expect(main).toBeHidden()

  await page.getByRole('link', { name: 'Back to dashboard' }).click()
  await expect(main).toBeVisible()
  await expect(page.getByRole('navigation', { name: 'Settings' })).toBeHidden()
})

test('on a phone, the menu opens with a button and closes after a choice', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  await page.setViewportSize({ width: 390, height: 844 })
  const servers = page
    .getByRole('navigation', { name: 'Main' })
    .getByRole('link', { name: 'Servers' })
  await expect(servers).toBeHidden()
  await page.getByRole('button', { name: 'Menu' }).click()
  await servers.click()
  await expect(page.getByRole('heading', { name: 'Servers', level: 1 })).toBeVisible()
  await expect(servers).toBeHidden()
})
