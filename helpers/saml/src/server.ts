import { createServer, type IncomingMessage, type Server } from "node:http";
import { object, readConnection, readService, text } from "./connection.ts";
import { type ErrorCode, HelperError } from "./errors.ts";
import { readProviderMetadata } from "./provider-metadata.ts";
import { finish, serviceMetadata, start } from "./saml.ts";

const MAX_BODY_BYTES = 1_000_000;
const STATUS: Record<ErrorCode, number> = { invalid: 400, refused: 403, not_found: 404, too_large: 413, internal: 500 };

type Body = Record<string, unknown>;
const ROUTES: Record<string, (body: Body) => unknown> = {
  "POST /start": (b) => start({ connection: readConnection(b.connection), relay_state: text(b, "relay_state") }),
  "POST /finish": (b) =>
    finish({
      connection: readConnection(b.connection),
      saml_response: text(b, "saml_response"),
      request_id: text(b, "request_id"),
    }),
  "POST /service-metadata": (b) => serviceMetadata({ connection: readService(b.connection) }),
  "POST /provider-metadata": (b) => readProviderMetadata({ xml: text(b, "xml") }),
};

export function createHelper(): Server {
  return createServer(async (req, res) => {
    let status = 200;
    let answer: unknown;
    try {
      answer = await handle(req);
    } catch (error) {
      const known = error instanceof HelperError ? error : new HelperError("internal", "Something went wrong.");
      // Only the kind of error and the place. A message could hold part of an answer or a key.
      if (known !== error) console.error("internal error:", (error as Error)?.stack?.match(/^\s+at .*$/m)?.[0]?.trim());
      status = STATUS[known.code];
      answer = { error: { code: known.code, message: known.message, field: known.field } };
    }
    res.writeHead(status, { "content-type": "application/json" });
    res.end(JSON.stringify(answer));
  });
}

async function handle(req: IncomingMessage): Promise<unknown> {
  const route = `${req.method} ${req.url}`;
  if (route === "GET /health") return { status: "ok" };
  const run = Object.hasOwn(ROUTES, route) ? ROUTES[route] : undefined;
  if (!run) throw new HelperError("not_found", "There is no such route.");
  return run(object(await readJson(req), null));
}

async function readJson(req: IncomingMessage): Promise<unknown> {
  const chunks: Buffer[] = [];
  let size = 0;
  for await (const chunk of req as AsyncIterable<Buffer>) {
    size += chunk.length;
    // Reads on without keeping it, so the caller gets the answer instead of a broken connection.
    if (size <= MAX_BODY_BYTES) chunks.push(chunk);
  }
  if (size > MAX_BODY_BYTES) throw new HelperError("too_large", "The request is larger than 1 MB.");
  try {
    return JSON.parse(Buffer.concat(chunks).toString("utf8"));
  } catch {
    throw new HelperError("invalid", "The request is not JSON.");
  }
}
