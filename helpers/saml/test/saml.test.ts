import assert from "node:assert/strict";
import { verify } from "node:crypto";
import { describe, test } from "node:test";
import { inflateRawSync } from "node:zlib";
import type { HelperError } from "../src/errors.ts";
import { finish, serviceMetadata, start } from "../src/saml.ts";
import { answer, type Answer, CALLBACK_URL, connection, ENTITY_ID, makeKey } from "./stand-in.ts";

const signIn = (a: Answer = {}, expected = "_request") =>
  finish({ connection: connection(), saml_response: answer(a), request_id: expected });

async function refused(what: Promise<unknown>, message: RegExp) {
  await assert.rejects(what, (e: HelperError) => {
    assert.equal(e.name, "HelperError", String((e as Error).stack));
    assert.equal(e.code, "refused", e.message);
    assert.match(e.message, message);
    return true;
  });
}

describe("start", () => {
  test("sends the person to the provider with a new request each time", async () => {
    const a = await start({ connection: connection(), relay_state: "state-1" });
    const b = await start({ connection: connection(), relay_state: "state-1" });
    const url = new URL(a.url);
    assert.equal(url.origin + url.pathname, "https://idp.test/sso");
    assert.equal(url.searchParams.get("RelayState"), "state-1");
    const xml = inflateRawSync(Buffer.from(url.searchParams.get("SAMLRequest")!, "base64")).toString();
    assert.ok(xml.includes(`ID="${a.request_id}"`));
    assert.ok(xml.includes(`AssertionConsumerServiceURL="${CALLBACK_URL}"`));
    assert.ok(xml.includes(ENTITY_ID));
    assert.ok(!xml.includes("RequestedAuthnContext"), "would refuse people who sign in with a passkey");
    assert.notEqual(a.request_id, b.request_id);
  });

  test("keeps the provider's own query values", async () => {
    const c = connection({ idp_sign_in_url: "https://idp.test/sso?tenant=7" });
    const url = new URL((await start({ connection: c, relay_state: "s" })).url);
    assert.equal(url.searchParams.get("tenant"), "7");
    assert.ok(url.searchParams.get("SAMLRequest"));
  });

  test("signs the request when the connection has a key", async () => {
    const key = makeKey();
    const c = connection({ private_key: key.privateKey, certificate: key.certificate });
    const { url } = await start({ connection: c, relay_state: "s" });
    const query = url.slice(url.indexOf("?") + 1);
    const signature = new URL(url).searchParams.get("Signature")!;
    const signed = query.slice(0, query.indexOf("&Signature="));
    assert.match(signed, /rsa-sha256/);
    assert.ok(verify("sha256", Buffer.from(signed), key.certificate, Buffer.from(signature, "base64")));
  });
});

describe("finish accepts", () => {
  test("a signed assertion", async () => {
    const person = await signIn({
      attributes: { email: ["dana@example.com"], displayName: ["Dana"], groups: ["dev", "ops"] },
    });
    assert.deepEqual(person, {
      name_id: "person-1",
      name_id_format: "urn:oasis:names:tc:SAML:2.0:nameid-format:persistent",
      email: "dana@example.com",
      name: "Dana",
      attributes: { email: ["dana@example.com"], displayName: ["Dana"], groups: ["dev", "ops"] },
    });
  });
  test("a signed response around an unsigned assertion", async () => {
    assert.equal((await signIn({ sign: ["response"] })).name_id, "person-1");
  });
  test("both signed", async () => {
    assert.equal((await signIn({ sign: ["assertion", "response"] })).name_id, "person-1");
  });
  test("the second certificate, while the provider changes keys", async () => {
    const next = makeKey();
    const c = connection({ idp_certificates: [connection().idp_certificates[0]!, next.certificate] });
    const person = await finish({ connection: c, saml_response: answer({ key: next }), request_id: "_request" });
    assert.equal(person.name_id, "person-1");
  });
  test("a clock that is 30 seconds off", async () => {
    await signIn({ notBefore: new Date(Date.now() + 30_000) });
  });
  for (const name of [
    "mail",
    "urn:oid:0.9.2342.19200300.100.1.3",
    "http://schemas.xmlsoap.org/ws/2005/05/identity/claims/emailaddress",
  ]) {
    test(`the email from ${name}`, async () => {
      assert.equal((await signIn({ attributes: { [name]: ["dana@example.com"] } })).email, "dana@example.com");
    });
  }
  test("the email from the name ID when it is one", async () => {
    const person = await signIn({
      nameId: "dana@example.com",
      nameIdFormat: "urn:oasis:names:tc:SAML:1.1:nameid-format:emailAddress",
      attributes: {},
    });
    assert.equal(person.email, "dana@example.com");
  });
  test("a person without an email, and does not guess one", async () => {
    const person = await signIn({ nameId: "dana@example.com", attributes: {} });
    assert.equal(person.email, null);
  });
  test("a name made of first and last name", async () => {
    assert.equal((await signIn({ attributes: { firstName: ["Dana"], lastName: ["Li"] } })).name, "Dana Li");
  });
});

describe("finish refuses", () => {
  test("no signature", () => refused(signIn({ sign: [] }), /signature/i));
  test("a signature by someone else", () => refused(signIn({ key: makeKey() }), /signature/i));
  test("a name changed after signing", () =>
    refused(signIn({ tamper: (x) => x.replace("person-1", "admin") }), /signature/i));
  test("SHA-1 signatures", () => refused(signIn({ algorithm: "sha1" }), /SHA-1/));
  test("SHA-1 on the response around a good assertion", () =>
    refused(signIn({ algorithm: "sha1", sign: ["response"] }), /SHA-1/));

  test("a forged assertion wrapped around the signed one", () =>
    refused(
      signIn({
        tamper: (x) => {
          const signed = x.slice(x.indexOf("<saml:Assertion"), x.indexOf("</samlp:Response>"));
          const forged = signed
            .replace(/<Signature[\s\S]*<\/Signature>/, "")
            .replace("person-1", "admin")
            .replace(/ID="_assertion\d+"/, 'ID="_evil"')
            .replace("</saml:Assertion>", `<saml:Advice>${signed}</saml:Advice></saml:Assertion>`);
          return x.replace(signed, forged);
        },
      }),
      /signature/i,
    ));
  test("a second assertion next to the signed one", () =>
    refused(
      signIn({
        tamper: (x) => {
          const signed = x.slice(x.indexOf("<saml:Assertion"), x.indexOf("</samlp:Response>"));
          const forged = signed.replace("person-1", "admin").replace(/ID="_assertion\d+"/, 'ID="_evil"');
          return x.replace(signed, forged + signed);
        },
      }),
      /signature/i,
    ));
  test("a comment that cuts a name short", async () => {
    // The signature ignores comments, so this still verifies. The whole name must come back.
    const person = await signIn({
      nameId: "admin@example.com.evil.test",
      tamper: (x) => x.replace("admin@example.com.evil", "admin@example.com<!-- -->.evil"),
    });
    assert.equal(person.name_id, "admin@example.com.evil.test");
  });
  test("a document type", () =>
    refused(signIn({ tamper: (x) => `<!DOCTYPE r [<!ENTITY a "b">]>${x}` }), /document type/));

  test("an answer to another request", () => refused(signIn({ requestId: "_other" }), /did not start here/));
  test("an answer nobody asked for", () => refused(signIn({ requestId: null }), /did not start here/));
  test("an unsigned request ID when the signed part names none", () =>
    refused(signIn({ requestId: null, responseRequestId: "_request" }), /did not start here/));
  test("the same answer twice", async () => {
    const body = { connection: connection(), saml_response: answer(), request_id: "_request" };
    await finish(body);
    await refused(finish(body), /already used/);
  });

  test("an answer for another service", () =>
    refused(signIn({ audience: "https://other.test" }), /meant for another service/));
  test("an answer for no service in particular", () => refused(signIn({ audience: null }), /meant for another service/));
  test("an answer sent to another address", () =>
    refused(signIn({ recipient: "https://other.test/callback" }), /another address/));
  test("an answer without an address", () => refused(signIn({ recipient: null }), /another address/));
  test("a confirmation that is not bearer", () =>
    refused(signIn({ method: "urn:oasis:names:tc:SAML:2.0:cm:sender-vouches" }), /another address/));
  test("another issuer", () => refused(signIn({ issuer: "https://evil.test" }), /issuer/i));
  test("an expired answer", () => refused(signIn({ notOnOrAfter: new Date(Date.now() - 120_000) }), /clock/));
  test("an answer from the future", () => refused(signIn({ notBefore: new Date(Date.now() + 120_000) }), /clock/));

  test("a name ID that changes every time", () =>
    refused(signIn({ nameIdFormat: "urn:oasis:names:tc:SAML:2.0:nameid-format:transient" }), /changes every time/));
  test("an empty name ID", () => refused(signIn({ nameId: "" }), /name ID/));
  test("an attribute that poses as the name ID", () =>
    refused(signIn({ nameId: null, attributes: { nameID: ["admin"] } }), /name ID/));
  test("a refusal by the provider", () => refused(signIn({ status: "Requester", sign: ["response"] }), /provider/));
  test("an encrypted answer, and says so", () =>
    refused(
      signIn({ tamper: (x) => x.replace(/<saml:Assertion [\s\S]*<\/saml:Assertion>/, '<saml:EncryptedAssertion xmlns:saml="urn:oasis:names:tc:SAML:2.0:assertion"/>') }),
      /encryption off/,
    ));
  test("text that is not XML", () =>
    refused(
      finish({ connection: connection(), saml_response: Buffer.from("hello").toString("base64"), request_id: "_r" }),
      /could not be read/,
    ));
});

describe("service metadata", () => {
  test("tells the provider who we are and where to answer", async () => {
    const { xml } = serviceMetadata({ connection: { entity_id: ENTITY_ID, callback_url: CALLBACK_URL } });
    assert.ok(xml.includes(`entityID="${ENTITY_ID}"`));
    assert.ok(xml.includes(`Location="${CALLBACK_URL}"`));
    assert.match(xml, /WantAssertionsSigned="true"/);
    assert.doesNotMatch(xml, /KeyDescriptor/);
  });
  test("holds the certificate but never the key", () => {
    const key = makeKey();
    const { xml } = serviceMetadata({
      connection: {
        entity_id: ENTITY_ID,
        callback_url: CALLBACK_URL,
        private_key: key.privateKey,
        certificate: key.certificate,
      },
    });
    assert.match(xml, /AuthnRequestsSigned="true"/);
    assert.ok(xml.replace(/\s/g, "").includes(key.certificate.replace(/-----.*?-----|\s/g, "")));
    assert.ok(!xml.includes("PRIVATE"));
  });
});
