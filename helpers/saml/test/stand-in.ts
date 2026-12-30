// A stand-in identity provider. It signs whatever it is told to, so tests can also make bad answers.
import { execFileSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { SignedXml } from "xml-crypto";
import type { Connection } from "../src/connection.ts";

export const ENTITY_ID = "https://podnest.test/api/v1/sso/sso_1";
export const CALLBACK_URL = "https://podnest.test/api/v1/sso/sso_1/callback";
export const IDP_ISSUER = "https://idp.test/metadata";

export interface Key {
  privateKey: string;
  certificate: string;
}

export function makeKey(): Key {
  const dir = mkdtempSync(join(tmpdir(), "podnest-saml-"));
  try {
    const key = join(dir, "key.pem");
    const cert = join(dir, "cert.pem");
    execFileSync(
      "openssl",
      ["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "2", "-subj", "/CN=stand-in", "-keyout", key, "-out", cert],
      { stdio: "ignore" },
    );
    return { privateKey: readFileSync(key, "utf8"), certificate: readFileSync(cert, "utf8") };
  } finally {
    rmSync(dir, { recursive: true });
  }
}

export const idpKey = makeKey();

export function connection(changes: Partial<Connection> = {}): Connection {
  return {
    entity_id: ENTITY_ID,
    callback_url: CALLBACK_URL,
    idp_issuer: IDP_ISSUER,
    idp_sign_in_url: "https://idp.test/sso",
    idp_certificates: [idpKey.certificate],
    ...changes,
  };
}

export interface Answer {
  requestId?: string | null;
  responseRequestId?: string | null;
  issuer?: string;
  audience?: string | null;
  recipient?: string | null;
  method?: string;
  nameId?: string | null;
  nameIdFormat?: string;
  attributes?: Record<string, string[]>;
  notBefore?: Date;
  notOnOrAfter?: Date;
  status?: string;
  sign?: ("assertion" | "response")[];
  key?: Key;
  algorithm?: "sha256" | "sha1";
  /** Changes the XML after it was signed. */
  tamper?: (xml: string) => string;
}

const soon = (seconds: number) => new Date(Date.now() + seconds * 1000);
let ids = 0;

/** Returns the base64 text a browser would post to the callback URL. */
export function answer(a: Answer = {}): string {
  const requestId = a.requestId === undefined ? "_request" : a.requestId;
  const responseRequestId = a.responseRequestId === undefined ? requestId : a.responseRequestId;
  const issuer = a.issuer ?? IDP_ISSUER;
  const audience = a.audience === undefined ? ENTITY_ID : a.audience;
  const recipient = a.recipient === undefined ? CALLBACK_URL : a.recipient;
  const from = (a.notBefore ?? soon(-10)).toISOString();
  const until = (a.notOnOrAfter ?? soon(300)).toISOString();
  const now = new Date().toISOString();
  const n = ++ids;
  const attr = (name: string, value: string | null) => (value === null ? "" : ` ${name}="${value}"`);
  const attributes = Object.entries(a.attributes ?? { email: ["dana@example.com"] })
    .map(
      ([name, values]) =>
        `<saml:Attribute Name="${name}">${values.map((v) => `<saml:AttributeValue>${v}</saml:AttributeValue>`).join("")}</saml:Attribute>`,
    )
    .join("");

  const assertion =
    `<saml:Assertion xmlns:saml="urn:oasis:names:tc:SAML:2.0:assertion" ID="_assertion${n}" Version="2.0" IssueInstant="${now}">` +
    `<saml:Issuer>${issuer}</saml:Issuer>` +
    `<saml:Subject>` +
    (a.nameId === null
      ? ""
      : `<saml:NameID Format="${a.nameIdFormat ?? "urn:oasis:names:tc:SAML:2.0:nameid-format:persistent"}">${a.nameId ?? "person-1"}</saml:NameID>`) +
    `<saml:SubjectConfirmation Method="${a.method ?? "urn:oasis:names:tc:SAML:2.0:cm:bearer"}">` +
    `<saml:SubjectConfirmationData NotOnOrAfter="${until}"${attr("Recipient", recipient)}${attr("InResponseTo", requestId)}/>` +
    `</saml:SubjectConfirmation></saml:Subject>` +
    `<saml:Conditions NotBefore="${from}" NotOnOrAfter="${until}">` +
    (audience === null ? "" : `<saml:AudienceRestriction><saml:Audience>${audience}</saml:Audience></saml:AudienceRestriction>`) +
    `</saml:Conditions>` +
    `<saml:AuthnStatement AuthnInstant="${now}" SessionIndex="_session"/>` +
    (attributes ? `<saml:AttributeStatement>${attributes}</saml:AttributeStatement>` : "") +
    `</saml:Assertion>`;

  const status = a.status ?? "Success";
  let xml =
    `<samlp:Response xmlns:samlp="urn:oasis:names:tc:SAML:2.0:protocol" ID="_response${n}" Version="2.0" IssueInstant="${now}" Destination="${CALLBACK_URL}"${attr("InResponseTo", responseRequestId)}>` +
    `<saml:Issuer xmlns:saml="urn:oasis:names:tc:SAML:2.0:assertion">${issuer}</saml:Issuer>` +
    `<samlp:Status><samlp:StatusCode Value="urn:oasis:names:tc:SAML:2.0:status:${status}"/></samlp:Status>` +
    (status === "Success" ? assertion : "") +
    `</samlp:Response>`;

  const sign = a.sign ?? ["assertion"];
  if (sign.includes("assertion") && status === "Success") xml = signElement(xml, "Assertion", a);
  if (sign.includes("response")) xml = signElement(xml, "Response", a);
  return Buffer.from(a.tamper ? a.tamper(xml) : xml).toString("base64");
}

function signElement(xml: string, element: "Assertion" | "Response", a: Answer): string {
  const sha1 = a.algorithm === "sha1";
  const signer = new SignedXml({
    privateKey: (a.key ?? idpKey).privateKey,
    canonicalizationAlgorithm: "http://www.w3.org/2001/10/xml-exc-c14n#",
    signatureAlgorithm: sha1
      ? "http://www.w3.org/2000/09/xmldsig#rsa-sha1"
      : "http://www.w3.org/2001/04/xmldsig-more#rsa-sha256",
  });
  const xpath = `//*[local-name(.)='${element}']`;
  signer.addReference({
    xpath,
    digestAlgorithm: sha1 ? "http://www.w3.org/2000/09/xmldsig#sha1" : "http://www.w3.org/2001/04/xmlenc#sha256",
    transforms: ["http://www.w3.org/2000/09/xmldsig#enveloped-signature", "http://www.w3.org/2001/10/xml-exc-c14n#"],
  });
  signer.computeSignature(xml, { location: { reference: `${xpath}/*[local-name(.)='Issuer']`, action: "after" } });
  return signer.getSignedXml();
}
