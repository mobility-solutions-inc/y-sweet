import { afterEach, expect, test, vi } from 'vitest'
import { DocumentManager } from '@y-sweet/sdk'

afterEach(() => {
  vi.restoreAllMocks()
})

test.each([null, undefined, 'transport failed'])(
  'wraps a non-Error fetch rejection (%s) as a Y-Sweet error',
  async (reason) => {
    vi.spyOn(globalThis, 'fetch').mockRejectedValue(reason)
    const manager = new DocumentManager('ys://localhost:8080')

    await expect(manager.checkStore()).rejects.toMatchObject({
      cause: { code: 'Unknown', message: String(reason) },
    })
  },
)

test('preserves connection-refused details from a fetch error', async () => {
  vi.spyOn(globalThis, 'fetch').mockRejectedValue(
    new TypeError('fetch failed', {
      cause: { code: 'ECONNREFUSED', address: '127.0.0.1', port: 8080 },
    }),
  )
  const manager = new DocumentManager('ys://localhost:8080')

  await expect(manager.checkStore()).rejects.toMatchObject({
    cause: { code: 'ServerRefused', address: '127.0.0.1', port: 8080 },
  })
})
