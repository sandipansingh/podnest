import { expect, test } from 'vitest'
import { withLinks } from './gpus'

test('the guide in a problem becomes a link of its own', () => {
  const guide = 'https://docs.nvidia.com/datacenter/tesla/driver-installation-guide/'
  expect(withLinks(`The driver is missing. Look again: ${guide}`)).toEqual([
    { text: 'The driver is missing. Look again: ' },
    { text: guide, href: guide },
  ])
})

test('nothing else becomes a link', () => {
  for (const text of ['No card.', 'See https://docs.nvidia.com.example.com/a', 'http://x.com']) {
    expect(withLinks(text)).toEqual([{ text }])
  }
})
