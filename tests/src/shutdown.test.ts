import { afterEach, beforeAll, expect, test } from 'vitest'
import type { ChildProcess } from 'child_process'
import { execSync, spawn } from 'child_process'
import { once } from 'events'
import { mkdtempSync, rmSync } from 'fs'
import { createServer } from 'http'
import type { AddressInfo } from 'net'
import { tmpdir } from 'os'
import { join, resolve } from 'path'
import * as Y from 'yjs'
import { CRATE_BASE, S3_CONFIG, s3Store } from './server'

const BINARY = resolve(CRATE_BASE, process.env.CARGO_TARGET_DIR ?? 'target', 'debug', 'y-sweet')
const TEN_MINUTES_IN_MS = 10 * 60 * 1_000

const cleanups: (() => void)[] = []

beforeAll(() => {
  execSync('cargo build', { cwd: CRATE_BASE, stdio: 'ignore' })
}, TEN_MINUTES_IN_MS)

afterEach(() => {
  // Newest first, so that servers stop before their data is deleted.
  for (const cleanup of cleanups.splice(0).reverse()) cleanup()
})

/** Starts y-sweet on a free port. Returns once it accepts requests. */
async function start(
  args: string[],
  env: Record<string, string>,
): Promise<{ url: string; child: ChildProcess }> {
  const child = spawn(BINARY, [...args, '--port=0'], {
    env: { ...process.env, ...env },
    stdio: ['ignore', 'pipe', 'inherit'],
  })
  cleanups.push(() => child.kill('SIGKILL'))

  const url = await new Promise<string>((resolve, reject) => {
    let log = ''
    child.stdout.on('data', (chunk) => {
      log += chunk
      const address = /Listening on \w+:\/\/(\S+)/.exec(log)
      if (address) resolve(`http://${address[1]}`)
    })
    child.on('exit', () => reject(new Error(`y-sweet did not start: ${log}`)))
  })
  return { url, child }
}

/** Edits a document, stops the server right away, and expects a new server to have the edit. */
async function expectEditToSurvive(
  signal: NodeJS.Signals,
  docPath: string,
  args: string[],
  env: Record<string, string> = {},
) {
  // Only `serve-doc` uses this header.
  const headers = { 'X-Verified-User-Data': JSON.stringify({ authorization: 'full' }) }

  const first = await start(args, env)
  const edited = new Y.Doc()
  edited.getText('text').insert(0, 'hello')
  const body = Y.encodeStateAsUpdate(edited) as Uint8Array<ArrayBuffer>
  const response = await fetch(`${first.url}${docPath}/update`, { method: 'POST', body, headers })
  expect(response.status).toBe(200)

  const exit = once(first.child, 'exit')
  first.child.kill(signal)
  expect(await exit).toEqual([0, null])

  const second = await start(args, env)
  const saved = new Y.Doc()
  const update = await fetch(`${second.url}${docPath}/as-update`)
  Y.applyUpdate(saved, new Uint8Array(await update.arrayBuffer()))
  expect(saved.getText('text').toJSON()).toBe('hello')
}

test.each(['SIGTERM', 'SIGINT'] as const)('serve saves on %s', async (signal) => {
  const dataDir = mkdtempSync(join(tmpdir(), 'y-sweet-'))
  cleanups.push(() => rmSync(dataDir, { recursive: true }))

  await expectEditToSurvive(signal, '/d/mydoc', ['serve', dataDir])
})

if (S3_CONFIG) {
  const { path, env } = s3Store(S3_CONFIG)

  test('serve saves to S3 on SIGTERM', async () => {
    await expectEditToSurvive('SIGTERM', '/d/mydoc', ['serve', path], env)
  })
}

test('serve-doc saves on SIGTERM', async () => {
  // An S3 server that keeps objects in memory. Saving takes a while, as it does over a network.
  const objects = new Map<string, Buffer>()
  const s3 = createServer((request, response) => {
    const { pathname } = new URL(request.url!, 'http://s3')
    if (request.method === 'PUT') {
      const chunks: Buffer[] = []
      request.on('data', (chunk: Buffer) => chunks.push(chunk))
      request.on('end', () => {
        setTimeout(() => {
          objects.set(pathname, Buffer.concat(chunks))
          response.end()
        }, 200)
      })
    } else {
      const object = objects.get(pathname)
      response.statusCode = request.method === 'GET' && !object ? 404 : 200
      response.end(object)
    }
  })
  s3.listen(0, '127.0.0.1')
  await once(s3, 'listening')
  cleanups.push(() => s3.close())

  await expectEditToSurvive('SIGTERM', '', ['serve-doc'], {
    SESSION_BACKEND_KEY: 'mydoc',
    STORAGE_BUCKET: 'bucket',
    AWS_ACCESS_KEY_ID: 'test',
    AWS_SECRET_ACCESS_KEY: 'test',
    AWS_ENDPOINT_URL_S3: `http://127.0.0.1:${(s3.address() as AddressInfo).port}`,
    AWS_S3_USE_PATH_STYLE: 'true',
  })
})
