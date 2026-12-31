import { expect, test } from 'vitest'
import { covers, endOf } from './certificates'

test('a star stands for one part of a name', () => {
  const names = ['shop.com', '*.shop.com']
  const hosts = ['shop.com', 'www.shop.com', 'a.www.shop.com', 'myshop.com', 'com']
  expect(hosts.filter((host) => covers(names, host))).toEqual(['shop.com', 'www.shop.com'])
  expect(covers(['*.shop.com'], 'shop.com')).toBe(false)
})

test('the end of a certificate is a date', () => {
  const end = new Date(2027, 2, 31, 12).getTime()
  expect(endOf(end, end - 1)).toBe('Ends on 31 March 2027')
  expect(endOf(end, end)).toBe('Ended on 31 March 2027')
})
