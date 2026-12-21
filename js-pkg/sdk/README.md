<img src="https://raw.githubusercontent.com/drifting-in-space/y-sweet/main/logo.svg" />

# @y-sweet/sdk

[![GitHub Repo stars](https://img.shields.io/github/stars/drifting-in-space/y-sweet?style=social)](https://github.com/drifting-in-space/y-sweet)
[![Chat on Discord](https://img.shields.io/static/v1?label=chat&message=discord&color=404eed)](https://discord.gg/N5sEpsuhh9)
[![npm](https://img.shields.io/npm/v/@y-sweet/sdk)](https://www.npmjs.com/package/@y-sweet/sdk)

JavaScript/TypeScript backend SDK for building collaboration features with y-sweet.

## Installation
```
npm install @y-sweet/sdk
```

## Documentation
Read the [documentation](https://www.y-sweet.dev/) for guides and API references.

## Examples
Explore our [collaborative examples](https://github.com/drifting-in-space/y-sweet) to help you get started.

All examples are open source and live in this repository, within [/examples](https://github.com/drifting-in-space/y-sweet/tree/main/examples).

# Using @y-sweet/sdk

Here’s how access control works in y-sweet:

- Your client asks your server for a client token for a specific document.
- Your server checks that the user may open that document, uses this SDK to get a client token from y-sweet, and returns it to the client.
- Your client then connects to y-sweet using the client token. If the token stops working, for example because it expired, the client asks your server for a new one.

The client token contains all the information needed for the client to connect to a y-sweet document, so the client doesn’t need any configuration.
But you _do_ need to tell your server how to talk to y-sweet, by passing a **connection string**.

A connection string combines a URL and a secret server token, like `yss://<server token>@y-sweet.example.com`. It starts with `yss://` if your y-sweet server uses HTTPS, and `ys://` if it doesn’t.
In production, keep it in a secret store, and pass it to your server code as an environment variable.

For development, `npx y-sweet@latest serve` runs a local server and prints its connection string. By default that’s `ys://127.0.0.1:8080`, with no server token.

For example, a Next.js page can give the client a [Server Function](https://react.dev/reference/rsc/server-functions) to call when it needs a token:

``` tsx filename="app/page.tsx"
import { YDocProvider } from '@y-sweet/react'
import { DocumentManager } from '@y-sweet/sdk'
import { App } from './App'

// Without CONNECTION_STRING, use a local y-sweet server.
const manager = new DocumentManager(process.env.CONNECTION_STRING || 'ys://127.0.0.1:8080')

export default function Home() {
  const docId = 'my-doc-id'

  async function getClientToken() {
    'use server'
    // In production, check here that the user is allowed to open this doc.
    return await manager.getOrCreateDocAndToken(docId)
  }

  return (
    <YDocProvider docId={docId} authEndpoint={getClientToken}>
      <App />
    </YDocProvider>
  )
}
```

`App` is your own client component. It can use the hooks from [`@y-sweet/react`](https://www.npmjs.com/package/@y-sweet/react), which you also need to install for this example.

`authEndpoint` can also be a URL on your server. The client sends it a `POST` request with a JSON body like `{ "docId": "my-doc-id" }`, and expects the client token back as JSON.
