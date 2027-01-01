import type { Page } from '@playwright/test'
import { expect, setUp, test } from './podnest.ts'

/** Calls the API as the person who is signed in on the page. */
async function call(page: Page, method: string, path: string, body?: object) {
  const answer = await page.evaluate(
    async ([method, path, body]) => {
      const answer = await fetch(`/api/v1${path}`, {
        method,
        headers: { 'content-type': 'application/json' },
        body,
      })
      return { ok: answer.ok, text: await answer.text() }
    },
    [method, path, body && JSON.stringify(body)] as const,
  )
  expect(answer.ok, answer.text).toBe(true)
  return JSON.parse(answer.text)
}

async function project(page: Page) {
  const me = await call(page, 'GET', '/me')
  const { id } = await call(page, 'POST', '/projects', {
    team_id: me.teams[0].id,
    name: 'Shop',
  })
  const { items } = await call(page, 'GET', `/environments?project_id=${id}`)
  const app = async (name: string, env: Record<string, string> = {}) => {
    const made = await call(page, 'POST', '/services', {
      environment_id: items[0].id,
      kind: 'app',
      name,
    })
    for (const [name, value] of Object.entries(env)) {
      await call(page, 'POST', `/services/${made.id}/env-vars`, {
        name,
        value,
      })
    }
    return made.id as string
  }
  const database = async (name: string) => {
    const made = await call(page, 'POST', '/services', {
      environment_id: items[0].id,
      kind: 'database',
      name,
      database: { engine: 'postgres' },
    })
    return made.id as string
  }
  return { id: id as string, app, database }
}

test('the map shows who uses whom and opens the right screen', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const { id, app, database } = await project(page)
  const web = await app('Web', { API_URL: 'http://token:hunter2@api:3000' })
  await app('Api', {
    DATABASE_URL: 'postgres://postgres:hunter2@shop-db:5432/postgres',
  })
  const db = await database('Shop DB')
  await app('Old page')

  await page.goto(`${podnest.url}/projects/${id}`)
  const map = page.getByRole('list', { name: 'Map of production' })
  await expect(map.getByRole('listitem')).toHaveCount(4)
  const ground = map.locator('xpath=..')
  await expect(ground.locator('> svg > path[marker-end]')).toHaveCount(2)
  // The names of env vars show for what somebody points at, or reaches with the keyboard.
  await expect(ground.getByText('DATABASE_URL')).toBeHidden()
  await map.getByRole('link', { name: 'Api' }).focus()
  await expect(ground.getByText('DATABASE_URL')).toBeVisible()
  await expect(ground.getByText('API_URL')).toBeVisible()
  const shown = map.getByRole('link', { name: 'Shop DB' })
  await expect(map.getByText(/^PostgreSQL \d+$/)).toBeVisible()

  const table = page.getByRole('table', { name: 'Services in production' })
  await expect(table.getByRole('row', { name: 'Web' })).toContainText('Api through API_URL')
  await expect(table.getByRole('row', { name: 'Api' }).last()).toContainText(
    'Shop DB through DATABASE_URL',
  )
  await expect(table.getByRole('link', { name: 'Shop DB' })).toHaveAttribute(
    'href',
    `/databases/${db}`,
  )
  expect(await page.content()).not.toContain('hunter2')

  // A panel opens over the map. The keyboard goes there, and back again.
  await shown.click()
  await expect(page.getByRole('region', { name: 'Shop DB' })).toContainText('Used byApi')
  await page.keyboard.press('Escape')
  await expect(page.getByRole('region', { name: 'Shop DB' })).toBeHidden()
  await expect(shown).toBeFocused()

  await map.getByRole('link', { name: 'Web' }).focus()
  await page.keyboard.press('Enter')
  const panel = page.getByRole('region', { name: 'Web' })
  await expect(panel.getByText('There are no deploys yet.')).toBeVisible()
  await panel.getByRole('button', { name: 'Env vars' }).click()
  await expect(panel.getByRole('row', { name: /API_URL/ })).toBeVisible()
  await page.reload()
  await panel.getByRole('link', { name: 'Open page' }).click()
  await expect(page).toHaveURL(`${podnest.url}/projects/${id}/apps/${web}`)
  await expect(page.getByRole('heading', { name: 'Web', level: 1 })).toBeVisible()
})

test('each environment has its own tab with its own map', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const { id, app } = await project(page)
  await app('Web')
  await call(page, 'POST', '/environments', {
    project_id: id,
    name: 'staging',
  })
  await page.goto(`${podnest.url}/projects/${id}`)
  const tab = (name: string) =>
    page.getByRole('navigation', { name: 'Parts' }).getByRole('link', { name, exact: true })
  await expect(tab('production')).toHaveAttribute('aria-current', 'page')
  await tab('staging').click()
  await expect(page.getByText('Nothing runs here yet.')).toBeVisible()
  await expect(tab('staging')).toHaveAttribute('aria-current', 'page')
  await expect(tab('production')).not.toHaveAttribute('aria-current')
  await page.reload()
  await expect(tab('staging')).toHaveAttribute('aria-current', 'page')
  await tab('production').click()
  const map = page.getByRole('list', { name: 'Map of production' })
  await expect(map.getByRole('link', { name: 'Web' })).toBeVisible()
})

test('the map stays usable with 100 apps, and a phone shows only the table', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  const { id, app } = await project(page)
  await app('Api')
  for (let i = 1; i < 100; i++) await app(`App ${i}`, i <= 30 ? { API: 'http://api' } : {})

  await page.goto(`${podnest.url}/projects/${id}`)
  const map = page.getByRole('list', { name: 'Map of production' })
  await expect(map.getByRole('listitem')).toHaveCount(100)
  const wide = () =>
    page.evaluate(() => document.documentElement.scrollWidth > document.documentElement.clientWidth)
  expect(await wide()).toBe(false)
  const last = map.getByRole('link', { name: 'App 99', exact: true })
  await last.focus()
  await expect(last).toBeInViewport()
  await page.getByLabel('Find').fill('app 77')
  await expect(map.getByRole('listitem')).toHaveCount(1)

  await page.setViewportSize({ width: 390, height: 844 })
  await page.reload()
  await expect(page.getByRole('link', { name: /^App \d+$/ })).toHaveCount(99)
  await expect(map.getByRole('link')).toHaveCount(0)
  expect(await wide()).toBe(false)
})

test('a panel asks before typed text is lost', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const { id, app } = await project(page)
  await app('Web')
  await app('Api')
  await page.goto(`${podnest.url}/projects/${id}`)
  const map = page.getByRole('list', { name: 'Map' })
  await map.getByRole('link', { name: 'Web' }).click()
  const panel = page.getByRole('region', { name: 'Web' })
  await panel.getByRole('button', { name: 'Settings' }).click()
  const name = panel.getByLabel('Name', { exact: true })
  await name.fill('Web 2')
  await page.keyboard.press('Escape')
  const question = page.getByRole('dialog', { name: 'Close without saving?' })
  await expect(question).toBeVisible()
  await page.keyboard.press('Escape')
  await expect(question).toBeHidden()
  await expect(name).toHaveValue('Web 2')
  await page.keyboard.press('Escape')
  await question.getByRole('button', { name: 'Keep writing' }).click()
  // The X and the other tabs of the panel ask too.
  await panel.getByRole('button', { name: 'Close', exact: true }).click()
  await question.getByRole('button', { name: 'Keep writing' }).click()
  await panel.getByRole('button', { name: 'Env vars' }).click()
  const leave = page.getByRole('dialog', { name: 'Leave without saving?' })
  await leave.getByRole('button', { name: 'Keep writing' }).click()
  // So does another card. The panel can lie over it, so this one takes the keyboard.
  await map.getByRole('link', { name: 'Api' }).press('Enter')
  await leave.getByRole('button', { name: 'Keep writing' }).click()
  await expect(name).toHaveValue('Web 2')
  await panel.getByRole('button', { name: 'Close', exact: true }).click()
  await question.getByRole('button', { name: 'Close', exact: true }).click()
  await expect(panel).toBeHidden()
})
