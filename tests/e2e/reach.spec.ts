import type { Page } from '@playwright/test'
import { expect, setUp, test } from './podnest.ts'

const tab = (page: Page, name: string) =>
  page.getByRole('navigation', { name: 'Parts' }).getByRole('link', { name })

test('a person chooses who can open an app', async ({ page, podnest }, info) => {
  await setUp(page, podnest)
  await page.getByRole('button', { name: 'New project' }).click()
  await page.getByLabel('Name', { exact: true }).fill('My Shop')
  await page.getByRole('button', { name: 'Create project' }).click()
  await page.getByRole('link', { name: 'New app' }).first().click()
  await page.getByLabel('Name', { exact: true }).fill('Queue')
  await page.getByLabel('Repository', { exact: true }).fill('https://github.com/acme/queue')
  await page.getByRole('button', { name: 'Create without deploying' }).click()
  await expect(page.getByRole('heading', { name: 'Queue', level: 1 })).toBeVisible()

  const choice = page.getByLabel('Who can open it')
  const save = page.getByRole('button', { name: 'Save', exact: true })
  const details = page.getByRole('region', { name: 'Details' })

  await tab(page, 'Settings').click()
  await expect(choice).toHaveValue('public')
  await page.getByLabel('Port', { exact: true }).fill('5672')
  await choice.selectOption('Only apps in the same environment')
  await expect(page.getByText('stop answering when you save')).toBeVisible()
  await page.screenshot({ path: info.outputPath('private.png'), fullPage: true })
  await save.click()
  await expect(page.getByText('stop answering when you save')).toBeHidden()
  await tab(page, 'Overview').click()
  await expect(details.getByText('http://queue:5672')).toBeVisible()

  await tab(page, 'Domains').click()
  await expect(page.getByText('Visitors cannot open Queue')).toBeVisible()
  await expect(page.getByRole('button', { name: 'Add domain' })).toBeHidden()
  await page.screenshot({ path: info.outputPath('domains.png'), fullPage: true })

  await tab(page, 'Settings').click()
  await choice.selectOption('Nobody, it works in the background')
  await expect(page.getByLabel('Port', { exact: true })).toBeHidden()
  await expect(page.getByLabel('Health check path')).toBeHidden()
  await page.screenshot({ path: info.outputPath('nobody.png'), fullPage: true })
  await save.click()
  await expect(page.getByText('This counts from the next deploy.')).toBeHidden()
  await tab(page, 'Overview').click()
  await expect(details.getByText('It works in the background')).toBeVisible()

  // The port is still there after a change of mind.
  await tab(page, 'Settings').click()
  await expect(choice).toHaveValue('nobody')
  await choice.selectOption('Everyone on the internet')
  await expect(page.getByLabel('Port', { exact: true })).toHaveValue('5672')
  await save.click()
  await tab(page, 'Domains').click()
  await expect(page.getByRole('button', { name: 'Add domain' })).toBeVisible()
})
