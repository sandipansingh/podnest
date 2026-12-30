import { randomBytes } from "node:crypto";
import {
  type CacheProvider,
  generateServiceProviderMetadata,
  InMemoryCacheProvider,
  type Profile,
  SAML,
  type SamlConfig,
  SamlStatusError,
  ValidateInResponseTo,
} from "@node-saml/node-saml";
import type { Connection, Service } from "./connection.ts";
import { HelperError } from "./errors.ts";
import { ASSERTION, elements, hasDocumentType, parseXml, SIGNATURE } from "./xml.ts";

export interface Person {
  /** Who this is at the provider. Stays the same, so accounts are matched on it. */
  name_id: string;
  name_id_format: string | null;
  email: string | null;
  name: string | null;
  attributes: Record<string, string[]>;
}

const CLOCK_SKEW_MS = 60_000;
const EMAIL_FORMAT = "urn:oasis:names:tc:SAML:1.1:nameid-format:emailAddress";
const TRANSIENT_FORMAT = "urn:oasis:names:tc:SAML:2.0:nameid-format:transient";
const BEARER = "urn:oasis:names:tc:SAML:2.0:cm:bearer";
const CLAIMS = "http://schemas.xmlsoap.org/ws/2005/05/identity/claims/";

const EMAIL_NAMES = ["email", "mail", "emailAddress", "urn:oid:0.9.2342.19200300.100.1.3", `${CLAIMS}emailaddress`];
const NAME_NAMES = [
  "displayName",
  "name",
  "cn",
  "urn:oid:2.16.840.1.113730.3.1.241",
  "http://schemas.microsoft.com/identity/claims/displayname",
];
const FIRST_NAMES = ["firstName", "givenName", "first_name", "urn:oid:2.5.4.42", `${CLAIMS}givenname`];
const LAST_NAMES = ["lastName", "surname", "sn", "last_name", "urn:oid:2.5.4.4", `${CLAIMS}surname`];

/** Assertions already used, kept only until each one expires. */
const used = new InMemoryCacheProvider();

export async function start(input: {
  connection: Connection;
  relay_state: string;
}): Promise<{ url: string; request_id: string }> {
  const requestId = `_${randomBytes(20).toString("hex")}`;
  const saml = new SAML(options(input.connection, requestId));
  return { url: await saml.getAuthorizeUrlAsync(input.relay_state, {}), request_id: requestId };
}

/** `request_id` is the one `start` returned for this browser. The caller must accept each only once. */
export async function finish(input: {
  connection: Connection;
  saml_response: string;
  request_id: string;
}): Promise<Person> {
  const { connection, request_id: requestId, saml_response: response } = input;
  checkBeforeVerifying(Buffer.from(response, "base64").toString("utf8"));

  let profile: Profile | null;
  try {
    const saml = new SAML(options(connection, requestId));
    ({ profile } = await saml.validatePostResponseAsync({ SAMLResponse: response }));
  } catch (error) {
    throw explain(error);
  }
  if (!profile?.getAssertion) throw refused("The provider did not say who signed in.");
  const signed: Record<string, any> = profile.getAssertion();
  checkAddressedToUs(signed, connection.callback_url, requestId);
  return person(profile, signed);
}

export function serviceMetadata(input: { connection: Service }): { xml: string } {
  const { entity_id: issuer, callback_url: callbackUrl, private_key: key, certificate } = input.connection;
  const xml = generateServiceProviderMetadata({
    issuer,
    callbackUrl,
    identifierFormat: null,
    wantAssertionsSigned: true,
    ...(key && certificate ? { privateKey: key, publicCerts: certificate, ...SIGNING } : {}),
  });
  return { xml };
}

const SIGNING = { signatureAlgorithm: "sha256", digestAlgorithm: "sha256" } as const;

function options(connection: Connection, requestId: string): SamlConfig {
  return {
    issuer: connection.entity_id,
    audience: connection.entity_id,
    callbackUrl: connection.callback_url,
    entryPoint: connection.idp_sign_in_url,
    idpIssuer: connection.idp_issuer,
    idpCert: connection.idp_certificates,
    ...(connection.private_key ? { privateKey: connection.private_key, ...SIGNING } : {}),
    // Let the provider choose the name ID, and how people prove who they are.
    identifierFormat: null,
    disableRequestedAuthnContext: true,
    // Providers sign the assertion, the response around it, or both. With both options off, node-saml
    // still refuses an answer in which neither is signed, and reads only the signed part.
    wantAssertionsSigned: false,
    wantAuthnResponseSigned: false,
    acceptedClockSkewMs: CLOCK_SKEW_MS,
    validateInResponseTo: ValidateInResponseTo.always,
    rejectReplayedAssertions: true,
    generateUniqueId: () => requestId,
    cacheProvider: onlyThisRequest(requestId),
  };
}

/** node-saml asks this which requests are open. Only the caller's one is. */
function onlyThisRequest(requestId: string): CacheProvider {
  const find = async (key: string | null) => (key === requestId ? new Date().toISOString() : null);
  return {
    saveAsync: async (_key, value) => ({ value, createdAt: Date.now() }),
    getAsync: find,
    removeAsync: find,
    consumeAsync: find,
    saveIfAbsentAsync: (key, value, expiresAtMs) => used.saveIfAbsentAsync(key, value, expiresAtMs),
  };
}

function checkBeforeVerifying(xml: string): void {
  if (hasDocumentType(xml)) throw refused("The provider's answer has a document type, which is not allowed.");
  const doc = parseXml(xml);
  if (!doc) throw refused("The provider's answer could not be read.");
  if (elements(doc, ASSERTION, "EncryptedAssertion").length > 0) {
    throw refused("The provider encrypts its answers, which Podnest does not support yet. Switch encryption off there.");
  }
  const methods = [...elements(doc, SIGNATURE, "SignatureMethod"), ...elements(doc, SIGNATURE, "DigestMethod")];
  if (methods.some((m) => /sha1$/i.test(m.getAttribute("Algorithm") ?? ""))) {
    throw refused("The provider signs with SHA-1, which is no longer safe. Set it to SHA-256 there.");
  }
}

/** node-saml only warns when an answer was sent to another address, so this refuses it. */
function checkAddressedToUs(signed: Record<string, any>, callbackUrl: string, requestId: string): void {
  const confirmations: any[] = signed.Assertion?.Subject?.[0]?.SubjectConfirmation ?? [];
  const ours = confirmations.some((confirmation) => {
    const data = confirmation.SubjectConfirmationData?.[0]?.$;
    return (
      confirmation.$?.Method === BEARER &&
      data?.Recipient === callbackUrl &&
      data.InResponseTo === requestId &&
      Date.parse(data.NotOnOrAfter) + CLOCK_SKEW_MS > Date.now()
    );
  });
  if (!ours) throw refused(`The provider's answer was made for another address. Set it to ${callbackUrl} there.`);
}

function person(profile: Profile, signed: Record<string, any>): Person {
  // Not from `profile`, where an attribute called nameID stands in when the real one is missing.
  const name = signed.Assertion?.Subject?.[0]?.NameID?.[0];
  const nameId: string | undefined = name?._;
  const format: string | undefined = name?.$?.Format;
  if (!nameId) throw refused("The provider's answer has no name ID, so it does not say who signed in.");
  if (format === TRANSIENT_FORMAT) {
    throw refused("The provider sends a name ID that changes every time. Set it to persistent or email there.");
  }
  const attributes: Record<string, string[]> = Object.fromEntries(
    Object.entries(profile.attributes ?? {}).map(([name, value]) => [
      name,
      [value].flat().filter((v): v is string => typeof v === "string"),
    ]),
  );
  const first = (names: string[]) => names.map((n) => attributes[n]?.[0]?.trim()).find(Boolean) ?? null;
  const parts = [first(FIRST_NAMES), first(LAST_NAMES)].filter(Boolean).join(" ");
  return {
    name_id: nameId,
    name_id_format: format ?? null,
    email: first(EMAIL_NAMES) ?? (format === EMAIL_FORMAT ? nameId : null),
    name: first(NAME_NAMES) ?? (parts || null),
    attributes,
  };
}

function refused(message: string): HelperError {
  return new HelperError("refused", message);
}

const REASONS: [RegExp, string][] = [
  [/replay|already/i, "This answer was already used. Sign in again."],
  [/InResponseTo/i, "This sign-in did not start here, or it took too long. Sign in again."],
  [/signature|signed/i, "The signature is missing or does not match the provider's certificate."],
  [/audience/i, "The answer was meant for another service. Check the entity ID at the provider."],
  [/issuer/i, "The answer came from another issuer than the one in the settings."],
  [/expired|not yet valid|subject confirmation/i, "The answer is not valid at this time. Check the clock of both servers."],
];

/** Puts node-saml's reason into plain words. Unknown ones are passed on, since only admins can fix them. */
function explain(error: unknown): HelperError {
  const message = error instanceof Error ? error.message : String(error);
  if (error instanceof SamlStatusError) return refused(`The provider refused the sign-in: ${message}`);
  const known = REASONS.find(([pattern]) => pattern.test(message));
  return refused(known ? known[1] : `The provider's answer was refused: ${message}`);
}
