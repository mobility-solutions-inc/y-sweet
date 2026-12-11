import { expect, test } from 'vitest'
import { debuggableJsValue } from '../../debugger/src/lib/debuggable/builtins'
import { debuggableYjsItem } from '../../debugger/src/lib/debuggable/yjs'

test('represents null as a scalar rather than trying to enumerate it', () => {
  const value = debuggableJsValue(null)

  expect(value.type()).toBe('scalar')
  expect(value.value()).toBeNull()
  expect(value.entries()).toEqual([])
})

test('handles string values from Yjs arrays without reading Item internals', () => {
  const value = debuggableYjsItem('hello')

  expect(value.type()).toBe('scalar')
  expect(value.value()).toBe('hello')
})

test('handles array values from Yjs without reading Item internals', () => {
  const value = debuggableYjsItem(['hello'])

  expect(value.type()).toBe('list')
  expect(value.entries()[0].value.value()).toBe('hello')
})
