import assert from "node:assert/strict";
import { test } from "node:test";

import { all, createPodnest, done, PodnestError } from "../src/index.ts";

type Handler = (request: Request) => Response | Promise<Response>;

/** A client whose requests go to `handler`, and the requests it sent. */
function fake(handler: Handler, apiKey?: string) {
  const sent: Request[] = [];
  const podnest = createPodnest({
    url: "https://podnest.test/",
    apiKey,
    fetch: async (request) => {
      sent.push(request.clone());
      return handler(request);
    },
  });
  return { podnest, sent };
}

const json = (body: unknown, status = 200, headers: Record<string, string> = {}) =>
  new Response(JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json", ...headers },
  });

test("calls go below /api/v1, with the key as a bearer token", async () => {
  const { podnest, sent } = fake(() => json({ status: "ok" }), "pk_123");

  await podnest.GET("/projects/{id}", { params: { path: { id: "prj_1" } } });

  assert.equal(sent[0]?.url, "https://podnest.test/api/v1/projects/prj_1");
  assert.equal(sent[0]?.headers.get("authorization"), "Bearer pk_123");
});

test("without a key, the session cookie from sign-in is sent afterwards", async () => {
  const { podnest, sent } = fake((request) =>
    request.url.endsWith("/sign-in")
      ? json({ user_id: "usr_1" }, 200, {
          "set-cookie": "__Host-podnest_session=abc; Path=/; HttpOnly; Secure; SameSite=Lax",
        })
      : json({}),
  );

  await podnest.POST("/sign-in", { body: { email: "a@b.c", password: "secret secret" } });
  await podnest.GET("/me");

  assert.equal(sent[0]?.headers.get("cookie"), null);
  assert.equal(sent[1]?.headers.get("cookie"), "__Host-podnest_session=abc");
});

test("signing out forgets the session", async () => {
  const cookie = (value: string) => ({ "set-cookie": `__Host-podnest_session=${value}; Path=/` });
  const { podnest, sent } = fake((request) => {
    if (request.url.endsWith("/sign-in")) return json({}, 200, cookie("abc"));
    if (request.url.endsWith("/sign-out")) {
      return new Response(null, { status: 204, headers: cookie("") });
    }
    return json({});
  });

  await podnest.POST("/sign-in", { body: { email: "a@b.c", password: "secret secret" } });
  await podnest.POST("/sign-out");
  await podnest.GET("/me");

  assert.equal(sent[2]?.headers.get("cookie"), null);
});

test("an error answer is thrown with its code, field and status", async () => {
  const { podnest } = fake(() =>
    json({ error: { code: "invalid", message: "The name is empty.", field: "name" } }, 400),
  );

  await assert.rejects(
    podnest.GET("/me"),
    (error: unknown) =>
      error instanceof PodnestError &&
      error.status === 400 &&
      error.code === "invalid" &&
      error.field === "name" &&
      error.message === "The name is empty.",
  );
});

test("an error that is not from Podnest, as from a proxy, is thrown too", async () => {
  const { podnest } = fake(() => new Response("<html>Bad gateway</html>", { status: 502 }));

  await assert.rejects(
    podnest.GET("/me"),
    (error: unknown) =>
      error instanceof PodnestError && error.status === 502 && error.code === "unknown",
  );
});

test("done gives back what a change made", () => {
  assert.deepEqual(done({ id: "prj_1", audit_event_id: "aud_1" }), {
    id: "prj_1",
    audit_event_id: "aud_1",
  });
});

test("done throws if the change waits for approval", () => {
  const change = { before: null, after: {}, warnings: [] };

  assert.throws(
    () => done({ plan_id: "pln_1", change }),
    (error: unknown) =>
      error instanceof PodnestError && error.code === "not_done" && /pln_1/.test(error.message),
  );
});

test("all reads every page of a list", async () => {
  const { podnest, sent } = fake((request) =>
    new URL(request.url).searchParams.get("after") === "prj_1"
      ? json({ items: [{ id: "prj_2" }], next: null })
      : json({ items: [{ id: "prj_1" }], next: "prj_1" }),
  );

  const ids: string[] = [];
  for await (const project of all((after) =>
    podnest.GET("/projects", { params: { query: { after } } }),
  )) {
    ids.push(project.id);
  }

  assert.deepEqual(ids, ["prj_1", "prj_2"]);
  assert.equal(sent.length, 2);
});
