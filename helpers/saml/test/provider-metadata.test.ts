import assert from "node:assert/strict";
import { test } from "node:test";
import { readProviderMetadata } from "../src/provider-metadata.ts";
import { idpKey, makeKey } from "./stand-in.ts";

const bare = (pem: string) => pem.replace(/-----.*?-----|\s/g, "");
const MD = 'xmlns:md="urn:oasis:names:tc:SAML:2.0:metadata" xmlns:ds="http://www.w3.org/2000/09/xmldsig#"';
const keyXml = (pem: string, use = ' use="signing"') =>
  `<md:KeyDescriptor${use}><ds:KeyInfo><ds:X509Data><ds:X509Certificate>\n${bare(pem)}\n</ds:X509Certificate></ds:X509Data></ds:KeyInfo></md:KeyDescriptor>`;
const service = (binding: string, url: string) =>
  `<md:SingleSignOnService Binding="urn:oasis:names:tc:SAML:2.0:bindings:${binding}" Location="${url}"/>`;
const entity = (inside: string, attrs = "") =>
  `<md:EntityDescriptor ${MD} entityID="https://idp.test/metadata"><md:IDPSSODescriptor${attrs} protocolSupportEnumeration="urn:oasis:names:tc:SAML:2.0:protocol">${inside}</md:IDPSSODescriptor></md:EntityDescriptor>`;
const invalid = (xml: string, message: RegExp) =>
  assert.throws(
    () => readProviderMetadata({ xml }),
    (e: { code?: string; field?: string; message: string }) =>
      e.code === "invalid" && e.field === "xml" && message.test(e.message),
  );

test("reads what a connection needs", () => {
  const next = makeKey();
  const xml = entity(
    keyXml(idpKey.certificate) +
      keyXml(next.certificate, "") +
      keyXml(makeKey().certificate, ' use="encryption"') +
      service("HTTP-POST", "https://idp.test/post") +
      service("HTTP-Redirect", "https://idp.test/sso?a=1&amp;b=2"),
    ' WantAuthnRequestsSigned="true"',
  );
  const got = readProviderMetadata({ xml });
  assert.equal(got.idp_issuer, "https://idp.test/metadata");
  assert.equal(got.idp_sign_in_url, "https://idp.test/sso?a=1&b=2");
  assert.equal(got.wants_signed_requests, true);
  assert.deepEqual(got.idp_certificates.map(bare), [bare(idpKey.certificate), bare(next.certificate)]);
});

test("explains what is wrong", () => {
  const key = keyXml(idpKey.certificate);
  const redirect = service("HTTP-Redirect", "https://idp.test/sso");
  invalid("hello", /not SAML metadata/);
  invalid("", /not SAML metadata/);
  invalid("<html><body/></html>", /not SAML metadata/);
  invalid(`<!DOCTYPE a>${entity(key + redirect)}`, /document type/);
  invalid(entity(redirect), /no signing certificate/);
  invalid(entity(key + service("HTTP-POST", "https://idp.test/post")), /HTTP-Redirect/);
  invalid(entity(key + service("HTTP-Redirect", "javascript:alert(1)")), /sign-in address/);
  invalid(`<md:EntitiesDescriptor ${MD}>${entity(key + redirect)}${entity(key + redirect)}</md:EntitiesDescriptor>`, /more than one/);
});
