"use client";

import { useMap } from "@y-sweet/react";

export function Todos() {
  const todos = useMap<boolean>("todos");

  return (
    <main className="flex flex-col p-6">
      <h2 className="font-bold text-lg mb-2">
        When you're working on your app…
      </h2>
      <ol className="list-decimal list flex flex-col gap-3 mb-12">
        <li className="grid grid-cols-[auto_1fr] grid-auto-flow-row gap-x-4 gap-y-1 items-center">
          <input
            className="peer"
            type="checkbox"
            checked={todos.get("sync") || false}
            onChange={(e) => todos.set("sync", e.target.checked)}
          />
          <p className="col-start-2 peer-checked:line-through">
            Open{" "}
            <a href={window.location.href} target="_blank">
              this page in a new window
            </a>
            .
          </p>
          <p className="col-start-2 text-xs text-gray-500">
            Every interactive element on this page syncs its state with all
            visitors.
          </p>
        </li>
        <li className="grid grid-cols-[auto_1fr] grid-auto-flow-row gap-x-4 gap-y-1 items-center">
          <input
            className="peer"
            type="checkbox"
            checked={todos.get("types") || false}
            onChange={(e) => todos.set("types", e.target.checked)}
          />
          <p className="col-start-2 peer-checked:line-through">
            Learn how to use our{" "}
            <a
              href="https://docs.jamsocket.com/y-sweet/reference/react"
              target="_blank"
            >
              Y-Sweet React library
            </a>
            .
          </p>
          <p className="col-start-2 text-xs text-gray-500">
            Y-Sweet's React hooks make it easy to use state that automatically
            syncs.
          </p>
        </li>
      </ol>

      <h2 className="font-bold text-lg mb-2">When you're ready to go live…</h2>
      <ol className="list-decimal list-inside flex flex-col gap-3">
        <li className="grid grid-cols-[auto_1fr] grid-auto-flow-row gap-x-4 gap-y-1 items-center">
          <input
            className="peer"
            type="checkbox"
            checked={todos.get("authkey") || false}
            onChange={(e) => todos.set("authkey", e.target.checked)}
          />
          <p className="col-start-2 peer-checked:line-through">
            Create a key for your server with{" "}
            <code>npx y-sweet@latest gen-auth</code>.
          </p>
          <p className="col-start-2 text-xs text-gray-500">
            Without a key, anyone who can reach your server can read and edit
            your documents.
          </p>
        </li>
        <li className="grid grid-cols-[auto_1fr] grid-auto-flow-row gap-x-4 gap-y-1 items-center">
          <input
            className="peer"
            type="checkbox"
            checked={todos.get("server") || false}
            onChange={(e) => todos.set("server", e.target.checked)}
          />
          <p className="col-start-2 peer-checked:line-through">
            Use the key to run your own Y-Sweet server.
          </p>
          <p className="col-start-2 text-xs text-gray-500">
            <a
              href="https://github.com/mobility-solutions-inc/y-sweet/blob/main/docs/running.md#running-a-production-server"
              target="_blank"
            >
              This guide
            </a>{" "}
            shows how to save your documents and set up HTTPS.
          </p>
        </li>
        <li className="grid grid-cols-[auto_1fr] grid-auto-flow-row gap-x-4 gap-y-1 items-center">
          <input
            className="peer"
            type="checkbox"
            checked={todos.get("connstring") || false}
            onChange={(e) => todos.set("connstring", e.target.checked)}
          />
          <p className="col-start-2 peer-checked:line-through">
            Copy the connection string that your server prints.
          </p>
          <p className="col-start-2 text-xs text-gray-500">
            A connection string is like an API key that tells your Next.js app
            how to talk to Y-Sweet.
          </p>
        </li>
        <li className="grid grid-cols-[auto_1fr] grid-auto-flow-row gap-x-4 gap-y-1 items-center">
          <input
            className="peer"
            type="checkbox"
            checked={todos.get("env") || false}
            onChange={(e) => todos.set("env", e.target.checked)}
          />
          <p className="col-start-2 peer-checked:line-through">
            Add the connection string as the environment variable{" "}
            <code>CONNECTION_STRING</code>.
          </p>
          <p className="col-start-2 text-xs text-gray-500">
            Vercel has documentation on how to add an{" "}
            <a href="https://vercel.com/docs/projects/environment-variables">
              environment variable
            </a>{" "}
            to your project.
          </p>
        </li>
      </ol>
    </main>
  );
}
