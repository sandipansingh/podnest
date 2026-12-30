export type ErrorCode = "invalid" | "refused" | "not_found" | "too_large" | "internal";

/** An error whose message is safe to show. */
export class HelperError extends Error {
  readonly code: ErrorCode;
  readonly field: string | null;

  constructor(code: ErrorCode, message: string, field: string | null = null) {
    super(message);
    this.name = "HelperError";
    this.code = code;
    this.field = field;
  }
}
