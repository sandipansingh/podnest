import { expect, test } from 'vitest'
import { otherWww, readHost, readName, recordNames } from './host'

test('takes the name out of what people paste', () => {
  for (const text of [
    'shop.com',
    ' Shop.com ',
    'https://shop.com/cart?a=1',
    'shop.com.',
    'http://shop.com:8080',
  ]) {
    expect(readHost(text), text).toEqual({ host: 'shop.com' })
  }
  expect(readHost('bücher.example')).toEqual({ host: 'xn--bcher-kva.example' })
})

test('says what is wrong with anything that is no domain', () => {
  const wrong = [
    '',
    '  ',
    'shop',
    'localhost',
    '203.0.113.7',
    '[::1]',
    '*.shop.com',
    'my shop.com',
    'a_b.shop.com',
    '-a.com',
    'a..com',
    'user@shop.com',
    `${'a'.repeat(64)}.com`,
  ]
  for (const text of wrong) {
    expect(readHost(text).problem, text).toMatch(/\.$/)
  }
})

test('takes a star for all names below a domain', () => {
  expect(readName(' *.Shop.com ')).toEqual({ host: '*.shop.com' })
  expect(readName('https://*.shop.com/')).toEqual({ host: '*.shop.com' })
  expect(readName('shop.com')).toEqual({ host: 'shop.com' })
  for (const text of ['*', '*.', '*.com', '*shop.com', 'a.*.shop.com', '*.*.shop.com']) {
    expect(readName(text).problem, text).toMatch(/\.$/)
  }
  expect(recordNames('*.shop.com')).toEqual(['*', '*.shop.com'])
})

test('knows the other half of www and the bare domain', () => {
  expect(otherWww('shop.com')).toBe('www.shop.com')
  expect(otherWww('www.shop.co.uk')).toBe('shop.co.uk')
  expect(otherWww('shop.co.uk')).toBe('www.shop.co.uk')
  expect(otherWww('shop.com.br')).toBe('www.shop.com.br')
  expect(otherWww('blog.shop.co.uk')).toBeUndefined()
  // It may be a subdomain, where nobody types www.
  expect(otherWww('blog.shop.com')).toBeUndefined()
})

test('names the short forms that DNS providers ask for', () => {
  expect(recordNames('shop.com')).toEqual(['@', 'shop.com'])
  expect(recordNames('blog.shop.com')).toEqual(['blog', 'blog.shop.com'])
  expect(recordNames('a.b.shop.com')).toEqual(['a.b', 'a.b.shop.com'])
})

test('knows endings of two parts', () => {
  for (const ending of ['co.uk', 'com.br', 'co.in', 'com.au', 'org.nz', 'or.jp', 'me.uk']) {
    expect(recordNames(`shop.${ending}`)[0], ending).toBe('@')
    expect(recordNames(`*.shop.${ending}`)[0], ending).toBe('*')
    expect(recordNames(`www.shop.${ending}`)[0], ending).toBe('www')
  }
  // Short names of two parts are domains of their own, and so is `co` below another ending.
  expect(recordNames('com.ai')).toEqual(['@', 'com.ai'])
  expect(recordNames('co.shop.com')[0]).toBe('co')
})

test('goes by the zone of a DNS account where there is one', () => {
  expect(recordNames('a.shop.kawasaki.jp', 'shop.kawasaki.jp')[0]).toBe('a')
  expect(recordNames('apps.shop.com', 'apps.shop.com')[0]).toBe('@')
  expect(recordNames('_podnest.b.apps.shop.com', 'apps.shop.com')[0]).toBe('_podnest.b')
  // Another domain is no help.
  expect(recordNames('www.myshop.com', 'shop.com')[0]).toBe('www')
})
