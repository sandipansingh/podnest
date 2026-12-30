# SAML helper

Lets people sign in to Podnest with their company account over SAML 2.0. It is a small Node program
around [node-saml](https://github.com/node-saml/node-saml). `engine` starts it only when a SAML
connection is switched on, so it uses no memory otherwise.

It stores nothing and never opens a network connection. `web` sends each request over a Unix socket,
with everything it needs inside. Inside the container this is `/run/podnest/saml.sock` (change it with
`PODNEST_SAML_SOCKET`). On the server, and for `web`, it is `/run/podnest/saml/saml.sock`: the helper
gets only that folder, because engine's socket is in the one above.

`crates/engine/src/saml` runs the container without network, rights or a writable disk. It uses the
image `ghcr.io/sandipansingh/podnest-saml:<version>`, which each release must publish.
`PODNEST_SAML_IMAGE` replaces it.

## Routes

JSON in and out. Errors have the shape in [docs/api.md](../../docs/api.md).

| Route | Send | Get |
|---|---|---|
| `GET /health` | | `{ "status": "ok" }` |
| `POST /start` | `connection`, `relay_state` | `url` to send the browser to, `request_id` |
| `POST /finish` | `connection`, `saml_response`, `request_id` | `name_id`, `name_id_format`, `email`, `name`, `attributes` |
| `POST /service-metadata` | `connection` (only our own fields) | `xml` to give to the provider |
| `POST /provider-metadata` | `xml` from the provider | `idp_issuer`, `idp_sign_in_url`, `idp_certificates`, `wants_signed_requests` |

A `connection` is described in [src/connection.ts](src/connection.ts). A sign-in that is not accepted
answers 403 with the code `refused` and a reason for the admin.

## What the caller must do

1. Keep `request_id` for the browser that started, for example with a short-lived cookie, and accept
   it **once**, for 10 minutes at most. This is what ties an answer to a browser.
2. Match accounts on the connection and `name_id`, not on `email`. A provider can claim any email, so
   link to an existing account only for the domains that connection is allowed to use.
3. The provider posts the answer from its own site, so a `SameSite=Lax` cookie is not sent with it.
   The cookie for `request_id` needs `SameSite=None; Secure`, and the callback route cannot use the
   check for a foreign `Origin`.
4. Make an RSA key and certificate for each connection and always send them. Keycloak refuses unsigned
   requests by default, even when our metadata says that we do not sign.

## What it refuses

Answers that are unsigned, changed, signed by someone else or with SHA-1, expired, used before, made
for another service, address or request, or without a lasting name ID.

Not supported yet: encrypted answers, single sign-out, and sign-ins that start at the provider.

## Commands

| Command | Does |
|---|---|
| `npm ci --ignore-scripts` | Installs the libraries |
| `npm run check` | Type check |
| `npm test` | Tests with a stand-in provider. Needs `openssl` |
| `npm run test:provider` | Builds the image and signs a person in against Keycloak. Needs Docker |

If containers on your machine cannot download by themselves, set `PODNEST_TEST_BUILD_ARGS`, for
example to `--network host`.
