import { expect, test } from 'vitest'
import type { Month, MonthOfService } from '../../api/schema'
import { backupsText, countText, outageText, summary, uptimeText } from './words'

const shop: MonthOfService = {
  id: 'svc_1',
  name: 'Shop',
  kind: 'app',
  environment_name: 'Production',
  uptime: 99.98,
  checked_days: 30,
  deploys: 3,
  failed_deploys: 0,
  backups: 30,
  failed_backups: 1,
  last_backup_at: 5,
  visitors: 1200,
  views: 5000,
}
const month: Month = {
  project_name: 'Shop',
  from: 0,
  until: 30,
  services: [shop],
  outages: [],
  more_outages: 0,
}

test('what was not measured is said, and never counts as good', () => {
  expect(uptimeText(shop)).toBe('99.98 %')
  expect(uptimeText({ ...shop, checked_days: 4 })).toBe('99.98 % in 4 days')
  expect(uptimeText({ ...shop, uptime: null, checked_days: 0 })).toBe('Not measured')
  expect(countText(null)).toBe('Not counted')
  expect(countText(0)).toBe('0')
  expect(summary({ ...month, services: [{ ...shop, uptime: null }] })).toContain(
    'Uptime was not measured.',
  )
})

test('one sentence tells how the month was', () => {
  expect(summary(month)).toBe(
    'There was no outage. 3 new versions went live, and 30 backups were made.',
  )
  const outage = { service_name: 'Shop', rule: 'site.down', from: 0, until: 120_000 }
  expect(summary({ ...month, outages: [outage], more_outages: 2 })).toContain('were 3 outages')
  expect(outageText(outage)).toBe('Shop did not answer for 2 min')
  expect(outageText({ ...outage, until: null })).toBe('Shop does not answer now')
  expect(backupsText(shop)).toBe('30, and 1 failed')
})
