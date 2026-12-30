import { createPrivateKey, X509Certificate } from "node:crypto";
import { HelperError } from "./errors.ts";

/** Who we are, as the provider sees us. */
export interface Service {
  /** Our name at the provider. */
  entity_id: string;
  /** Where the provider sends its answer. */
  callback_url: string;
  /** Signs our requests. Needs `certificate` too. */
  private_key?: string | null;
  certificate?: string | null;
}

/** Everything needed to talk to one identity provider. The caller keeps it; the helper stores nothing. */
export interface Connection extends Service {
  idp_issuer: string;
  idp_sign_in_url: string;
  /** More than one while the provider changes its key. PEM, or only the base64 inside it. */
  idp_certificates: string[];
}

type Body = Record<string, unknown>;

export function object(value: unknown, field: string | null): Body {
  if (typeof value !== "object" || value === null || Array.isArray(value)) {
    throw new HelperError("invalid", field ? `${field} is missing.` : "The request must be a JSON object.", field);
  }
  return value as Body;
}

export function text(body: Body, field: string): string {
  const value = body[field];
  if (typeof value !== "string" || value.trim() === "") {
    throw new HelperError("invalid", `${field} is missing.`, field);
  }
  return value;
}

export function readService(value: unknown): Service {
  const body = object(value, "connection");
  const service: Service = { entity_id: text(body, "entity_id"), callback_url: webAddress(body, "callback_url") };
  if (body.private_key != null || body.certificate != null) {
    service.private_key = privateKey(text(body, "private_key"));
    service.certificate = certificate(text(body, "certificate"), "certificate");
    if (!new X509Certificate(service.certificate).checkPrivateKey(createPrivateKey(service.private_key))) {
      throw new HelperError("invalid", "The certificate does not belong to the private key.", "certificate");
    }
  }
  return service;
}

export function readConnection(value: unknown): Connection {
  const body = object(value, "connection");
  const certificates = body.idp_certificates;
  if (!Array.isArray(certificates) || certificates.length === 0) {
    throw new HelperError("invalid", "Add the provider's certificate.", "idp_certificates");
  }
  return {
    ...readService(body),
    idp_issuer: text(body, "idp_issuer"),
    idp_sign_in_url: webAddress(body, "idp_sign_in_url"),
    idp_certificates: certificates.map((c) => certificate(c, "idp_certificates")),
  };
}

/** Browsers are sent to these addresses, so `javascript:` and the like must not get through. */
export function isWebAddress(value: string): boolean {
  return URL.canParse(value) && ["https:", "http:"].includes(new URL(value).protocol);
}

function webAddress(body: Body, field: string): string {
  const value = text(body, field).trim();
  if (!isWebAddress(value)) {
    throw new HelperError("invalid", `${field} must be a full web address, such as https://example.com/sso.`, field);
  }
  return value;
}

/** Accepts PEM, or only the base64 inside it, and returns PEM. */
export function certificate(value: unknown, field: string): string {
  try {
    if (typeof value !== "string") throw new Error();
    const pem = value.includes("-----BEGIN");
    return new X509Certificate(pem ? value : Buffer.from(value, "base64")).toString();
  } catch {
    throw new HelperError("invalid", "This is not a certificate. Paste it as the provider shows it.", field);
  }
}

function privateKey(value: string): string {
  try {
    const key = createPrivateKey(value);
    if (key.asymmetricKeyType !== "rsa") throw new Error();
    return value;
  } catch {
    throw new HelperError("invalid", "This is not an RSA private key in PEM form.", "private_key");
  }
}
