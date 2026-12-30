import { certificate, isWebAddress } from "./connection.ts";
import { HelperError } from "./errors.ts";
import { elements, hasDocumentType, METADATA, parseXml, SIGNATURE } from "./xml.ts";

export interface ProviderMetadata {
  idp_issuer: string;
  idp_sign_in_url: string;
  idp_certificates: string[];
  wants_signed_requests: boolean;
}

/** Reads the metadata file of an identity provider, so nobody has to copy its values by hand. */
export function readProviderMetadata({ xml }: { xml: string }): ProviderMetadata {
  if (hasDocumentType(xml)) throw wrong("The metadata has a document type, which is not allowed.");
  const doc = parseXml(xml);
  const providers = doc ? elements(doc, METADATA, "IDPSSODescriptor") : [];
  const [provider] = providers;
  if (!provider) throw wrong("This is not SAML metadata of an identity provider.");
  if (providers.length > 1) throw wrong("The metadata lists more than one identity provider. Use the file for one.");

  const issuer = (provider.parentNode as typeof provider).getAttribute("entityID");
  if (!issuer) throw wrong("This is not SAML metadata: entityID is missing.");

  const redirect = elements(provider, METADATA, "SingleSignOnService").find(
    (s) => s.getAttribute("Binding") === "urn:oasis:names:tc:SAML:2.0:bindings:HTTP-Redirect",
  );
  if (!redirect) throw wrong("The provider does not offer sign-in by HTTP-Redirect, which Podnest needs.");
  const url = redirect.getAttribute("Location") ?? "";
  if (!isWebAddress(url)) throw wrong("The sign-in address in the metadata is not a web address.");

  const certificates = elements(provider, METADATA, "KeyDescriptor")
    .filter((k) => k.getAttribute("use") !== "encryption")
    .flatMap((k) => elements(k, SIGNATURE, "X509Certificate"))
    .map((c) => certificate(c.textContent ?? "", "xml"));
  if (certificates.length === 0) throw wrong("The metadata has no signing certificate.");

  return {
    idp_issuer: issuer,
    idp_sign_in_url: url,
    idp_certificates: [...new Set(certificates)],
    wants_signed_requests: ["true", "1"].includes(provider.getAttribute("WantAuthnRequestsSigned") ?? ""),
  };
}

function wrong(message: string): HelperError {
  return new HelperError("invalid", message, "xml");
}
