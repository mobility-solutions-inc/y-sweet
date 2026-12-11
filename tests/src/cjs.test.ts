import type * as Client from '@y-sweet/client'
import type * as ReactLibrary from '@y-sweet/react'
import type * as Sdk from '@y-sweet/sdk'
// CommonJS loading is the behavior under test in this file.
/* oxlint-disable typescript/no-require-imports */
import { expect, test } from 'vitest'

test('Can import SDK via require', () => {
  const sdk = require('@y-sweet/sdk') as typeof Sdk

  expect(sdk).toBeDefined()
  expect(sdk.DocumentManager).toBeDefined()
})

test('Can import React library via require', () => {
  const react = require('@y-sweet/react') as typeof ReactLibrary

  expect(react).toBeDefined()
  expect(react.useYDoc).toBeDefined()
})

test('Can import client library via require', () => {
  const client = require('@y-sweet/client') as typeof Client

  expect(client).toBeDefined()
  expect(client.createYjsProvider).toBeDefined()
})
