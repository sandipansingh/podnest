# Podnest TypeScript SDK

A small typed client for the [Podnest API](../docs/api.md). It is not on npm yet.

```ts
import { createPodnest, done } from "@podnest/sdk";

const podnest = createPodnest({ url: "https://deploy.example.com" });
await podnest.POST("/sign-in", { body: { email, password } });

const { data } = await podnest.POST("/projects", { body: { team_id, name: "Shop" } });
const { id } = done(data);
```

- Paths, fields and answers are typed from the API description, so your editor lists them.
- Any answer that is not a success is thrown as a `PodnestError` with `status`, `code` and `field`.
- `done(data)` gives what a change made. It throws `not_done` if the change waits for approval or
  was only planned with `?plan=true`.
- `all(...)` reads every page of a list.
- `apiKey` is sent as a bearer token. The server cannot make keys yet.
- Routes that are not built yet are typed too. They throw `not_built_yet`.
- Live logs: pass `parseAs: "stream"` and read the server-sent events yourself.

A full script is in [examples/projects.ts](examples/projects.ts).

## Working on it

| Command | Does |
|---|---|
| `npm ci` | Installs what is needed |
| `npm run generate` | Makes `src/schema.ts` from `dashboard/src/api/openapi.json` |
| `npm run build` | Generates and compiles to `dist` |
| `npm run check` | Builds, tests, and runs the example against a real server. Needs Rust |

`src/schema.ts` is never committed. It is made on every build, so it cannot fall behind the API.
