import { expect, setUp, test } from './podnest.ts'

test('problems come first, and Podnest fixes one after a yes', async ({ page, podnest }) => {
  await setUp(page, podnest)
  // A test has no full disk, so what the server finds and fixes is made up.
  const engine = { name: 'engine', ok: true, message: 'The part that runs apps works.' }
  const key = {
    name: 'key_file',
    ok: false,
    message: 'The key that protects all secrets is gone.',
    fix: 'Put your copy back.',
  }
  let disk: object = {
    ok: false,
    message: 'The disk is almost full.',
    fix: 'Podnest can delete its build cache.',
    can_fix: true,
  }
  await page.route('**/api/v1/system/doctor', (route) =>
    route.fulfill({
      json: [engine, key, { name: 'disk_space', ...disk }].map((one) => ({
        can_fix: false,
        ...one,
      })),
    }),
  )
  let sent = 0
  await page.route('**/api/v1/system/doctor/disk_space/fix', (route) => {
    sent += 1
    if (sent === 1) {
      const error = { code: 'conflict', message: 'It is being fixed already.' }
      return route.fulfill({ status: 409, json: { error } })
    }
    disk = { ...disk, fixing: true }
    return route.fulfill({ json: { id: 'job_1', audit_event_id: 'aud_1' } })
  })

  await page.getByRole('link', { name: 'Problems' }).click()
  await expect(page.getByRole('heading', { name: '2 problems' })).toBeVisible()
  await expect(page.getByText('Put your copy back.')).toBeVisible()
  await expect(page.getByText('The part that runs apps works.')).toBeVisible()
  const fix = page.getByRole('button', { name: 'Fix it' })
  await expect(fix).toHaveCount(1)

  await fix.click()
  const question = page.getByRole('dialog', { name: 'Let Podnest fix this?' })
  await expect(question).toContainText('Podnest can delete its build cache.')
  await question.getByRole('button', { name: 'Fix it' }).click()
  await expect(question.getByRole('alert')).toContainText('It is being fixed already.')
  await question.getByRole('button', { name: 'Fix it' }).click()
  await expect(question).toBeHidden()
  await expect(page.getByText('Podnest is fixing this…')).toBeVisible()
  await expect(fix).toHaveCount(0)

  disk = { ok: true, message: 'There is enough free disk space.' }
  await expect(page.getByRole('heading', { name: '1 problem' })).toBeVisible()
  await expect(page.getByText('There is enough free disk space.')).toBeVisible()
})

test('the real server is looked at', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await page.goto(`${podnest.url}/problems`)
  await expect(page.getByText('No update has failed.')).toBeVisible()
  await page.getByRole('button', { name: 'Look again' }).click()
  await expect(page.getByText('No update has failed.')).toBeVisible()
})
