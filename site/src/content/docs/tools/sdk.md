---
title: TypeScript SDK
description: A small typed client for the Podnest API.
---

The SDK is in the `sdk/` folder of the repository. It is not on npm yet, so build it and add it to
your project from there:

```sh
git clone https://github.com/sandipansingh/podnest
cd podnest/sdk && npm ci && npm run build
cd /path/to/your/project && npm install /path/to/podnest/sdk
```

Then, with an [API key](/docs/teams/api-keys/) in `PODNEST_API_KEY`:

```ts
import { createPodnest, done } from "@podnest/sdk";

const podnest = createPodnest({ url: "https://deploy.example.com", apiKey: process.env.PODNEST_API_KEY });

const { data } = await podnest.POST("/projects", { body: { team_id: "team_...", name: "Shop" } });
const { id } = done(data);
```

- Paths, fields and answers are typed from the API description.
- An answer that is not a success is thrown as a `PodnestError` with `status`, `code` and `field`.
- `done(data)` gives what a change made. It throws if the change waits for approval or was only
  planned.
- `all(...)` reads every page of a list.
- For live logs, pass `parseAs: "stream"` and read the server-sent events yourself.
- To find the ID of your team, run `podnest api GET /teams`, or read `/teams` with the SDK.
