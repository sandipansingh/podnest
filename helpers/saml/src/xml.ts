import { DOMParser } from "@xmldom/xmldom";

export const METADATA = "urn:oasis:names:tc:SAML:2.0:metadata";
export const ASSERTION = "urn:oasis:names:tc:SAML:2.0:assertion";
export const SIGNATURE = "http://www.w3.org/2000/09/xmldsig#";

/** Returns null when the text is not XML. */
export function parseXml(xml: string): Document | null {
  const fail = (message: string) => {
    throw new Error(message);
  };
  try {
    const parser = new DOMParser({ errorHandler: { warning: () => {}, error: fail, fatalError: fail } });
    const doc = parser.parseFromString(xml, "text/xml");
    return doc?.documentElement ? doc : null;
  } catch {
    return null;
  }
}

/** SAML never needs one, and entities inside one can hide or multiply text. */
export function hasDocumentType(xml: string): boolean {
  return /<!DOCTYPE/i.test(xml);
}

export function elements(parent: Document | Element, namespace: string, name: string): Element[] {
  return Array.from(parent.getElementsByTagNameNS(namespace, name)) as Element[];
}
