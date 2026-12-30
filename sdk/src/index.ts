/**
 * The TypeScript client for the Podnest API. `schema.ts` is made from the API description by
 * `npm run generate`, so every route and type here follows the server.
 */
import createClient, { type Client } from "openapi-fetch";

import type { components, paths } from "./schema.ts";

export type { components, paths };

/** The types the API takes and answers, such as `Schemas["Project"]`. */
export type Schemas = components["schemas"];

export type Podnest = Client<paths>;

export interface Options {
  /** Where the dashboard is, such as `https://deploy.example.com`. */
  url: string;
  /** For scripts. Without one, sign in with `POST /sign-in`, and the session is remembered. */
  apiKey?: string;
  /** Your own `fetch`, such as for tests or a proxy. */
  fetch?: (request: Request) => Promise<Response>;
}

/** Every answer that is not a success is thrown as this. */
export class PodnestError extends Error {
  override name = "PodnestError";
  /** The HTTP status, such as 403. */
  readonly status: number;
  /** Such as `forbidden` or `not_built_yet`. See docs/api.md. */
  readonly code: string;
  /** The field that is wrong, if the code is `invalid`. */
  readonly field: string | null;

  constructor(status: number, code: string, message: string, field: string | null = null) {
    super(message);
    this.status = status;
    this.code = code;
    this.field = field;
  }
}

const SESSION = "__Host-podnest_session=";

/** A client for one Podnest install. Paths and types are those of the API, without `/api/v1`. */
export function createPodnest(options: Options): Podnest {
  const podnest = createClient<paths>({
    baseUrl: `${options.url.replace(/\/+$/, "")}/api/v1`,
    ...(options.fetch && { fetch: options.fetch }),
  });
  // A browser keeps the cookie by itself and hides it from scripts. Elsewhere it is kept here.
  let session = "";

  podnest.use({
    onRequest({ request }) {
      if (options.apiKey) request.headers.set("authorization", `Bearer ${options.apiKey}`);
      else if (session) request.headers.set("cookie", session);
      return request;
    },
    async onResponse({ response }) {
      for (const cookie of response.headers.getSetCookie?.() ?? []) {
        const pair = cookie.split(";", 1)[0] ?? "";
        // Signing out sends the cookie back empty.
        if (pair.startsWith(SESSION)) session = pair === SESSION ? "" : pair;
      }
      if (!response.ok) throw await errorOf(response);
    },
  });
  return podnest;
}

async function errorOf(response: Response): Promise<PodnestError> {
  const body = (await response.json().catch(() => null)) as {
    error?: { code?: string; message?: string; field?: string | null };
  } | null;
  return new PodnestError(
    response.status,
    body?.error?.code ?? "unknown",
    body?.error?.message ?? `The server answered ${response.status}.`,
    body?.error?.field ?? null,
  );
}

/**
 * What a change made. A change can also come back not done: with `?plan=true`, or when a person has
 * to approve it first. Then this throws `not_done`.
 */
export function done<T>(data: T): Exclude<NonNullable<T>, { change: unknown }> {
  if (data === null || typeof data !== "object" || "change" in data) {
    const plan = (data as { plan_id?: string | null } | null | undefined)?.plan_id;
    const why = plan ? ` It waits for approval as plan ${plan}.` : "";
    throw new PodnestError(202, "not_done", `Nothing was changed yet.${why}`);
  }
  return data as Exclude<NonNullable<T>, { change: unknown }>;
}

/**
 * Every item of a list, page by page:
 * `for await (const project of all((after) => podnest.GET("/projects", { params: { query: { after } } })))`
 */
export async function* all<Item>(
  page: (after?: string) => Promise<{ data?: { items: Item[]; next?: string | null } }>,
): AsyncGenerator<Item, void, undefined> {
  let after: string | undefined;
  do {
    const { data } = await page(after);
    yield* data?.items ?? [];
    after = data?.next ?? undefined;
  } while (after);
}
