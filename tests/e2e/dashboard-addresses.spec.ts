import { expect, setUp, test } from './podnest.ts'

test('an owner lets only some addresses open the dashboard', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await page.goto(`${podnest.url}/settings/sign-in`)
  const list = page.getByRole('list', { name: 'Who can open the dashboard' })
  await expect(list).toContainText('Everyone')
  await list.getByRole('button', { name: 'Change' }).click()
  const window = page.getByRole('dialog')
  const field = window.getByLabel('IP addresses')
  const own = await field.inputValue()
  expect(own).not.toBe('')
  await field.fill('203.0.113.7')
  await window.getByRole('button', { name: 'Save' }).click()
  await expect(window.getByText('you would lock yourself out')).toBeVisible()

  await field.fill(`203.0.113.7\n${own}`)
  await window.getByRole('button', { name: 'Save' }).click()
  await expect(window).toBeHidden()
  await expect(list).toContainText('203.0.113.7')
  await list.getByRole('button', { name: 'Change' }).click()
  await window.getByRole('button', { name: 'Let everyone in' }).click()
  await expect(list).toContainText('Everyone')
})
