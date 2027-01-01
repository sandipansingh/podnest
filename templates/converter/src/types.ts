// The shape of one converted template. See ../../README.md.

export type Make =
  | "domain" | "password" | "symbols" | "lowercase" | "string" | "base64" | "hex"
  | "uuid" | "username" | "email" | "port" | "timestamp" | "jwt" | "input";

export interface Variable {
  name: string;
  make?: Make;
  value?: string;
  length?: number;
  required?: boolean;
  secret?: string;
  payload?: string;
  role?: string;
  unit?: "s" | "ms";
  at?: string;
}

export interface Route { service: string; port: number; domain: string; path: string; /** The service does not get the path. */ strip?: true }
export interface File { path: string; content: string }
export interface Source { collection: "dokploy" | "coolify"; path: string; commit: string; license: string }

export interface Template {
  slug: string;
  name: string;
  description?: string;
  category?: string;
  tags: string[];
  docs?: string;
  version: string;
  source: Source;
  also?: { collection: string; path: string };
  fixed?: boolean;
  needs: string[];
  variables: Variable[];
  web: Route[];
  files: File[];
  test?: { values?: Record<string, string>; timeoutSeconds?: number };
  compose: any;
}

/** A template that cannot be converted, with the reason shown in the report. */
export class Skip extends Error {}
