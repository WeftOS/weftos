/** A deliberate refusal: the caller gets a reason code, never an empty result. */
export class Refused extends Error {
  constructor(
    readonly code: string,
    message: string,
  ) {
    super(message);
    this.name = 'Refused';
  }
}

/** True across bundle copies, where `instanceof` is not. */
export function isRefused(error: unknown): error is Refused {
  return error instanceof Error && error.name === 'Refused' && 'code' in error;
}
