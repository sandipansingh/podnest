import { expect, openSettings, setUp, test } from './podnest.ts'

test('an owner leads a domain to a program on another machine', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await openSettings(page, 'Other programs')
  await page.getByRole('button', { name: 'Add a program' }).click()
  const window = page.getByRole('dialog')
  await window.getByLabel('Name').fill('Home Assistant')
  await window.getByLabel('Domain').fill('home.example.com')
  await window.getByLabel('IP address').fill('127.0.0.1')
  await window.getByLabel('Port').fill('8123')
  await window.getByRole('button', { name: 'Add program' }).click()
  await expect(window.getByText('This address leads to the server itself')).toBeVisible()

  await window.getByLabel('IP address').fill('192.168.1.20')
  await expect(window.getByLabel('Only people of the first team get in')).toBeChecked()
  await window.getByRole('button', { name: 'Add program' }).click()
  await expect(window).toBeHidden()
  const row = page.getByRole('row', { name: /Home Assistant/ })
  await expect(row).toContainText('http://192.168.1.20:8123')
  await expect(row).toContainText('Your team')

  await row.getByRole('button', { name: 'Change Home Assistant' }).click()
  await window.getByLabel('Only people of the first team get in').uncheck()
  await expect(window.getByText('Everyone on the internet can open the program')).toBeVisible()
  await window.getByRole('button', { name: 'Save' }).click()
  await expect(row).toContainText('Everyone')

  await row.getByRole('button', { name: 'Remove Home Assistant' }).click()
  await window.getByRole('button', { name: 'Remove program' }).click()
  await expect(page.getByText('No program is here yet')).toBeVisible()
  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(row).toBeVisible()
})
