// The one rule for a password of one's own (ADR 0023), as the server checks
// it (`auth/password.rs`), so that a form can say so before it's sent.

export const minPasswordLength = 12;
const maxPasswordLength = 256;

/** What the rule is, for a field's hint. */
export const passwordRule = `At least ${minPasswordLength} characters. There are no other rules.`;

/** What's wrong with a new password, if anything, above the hint that has the rule. Characters are counted as the server does. */
export function passwordProblem(password: string): string | undefined {
  const length = [...password.normalize("NFC")].length;
  if (length < minPasswordLength) return length === 0 ? "Choose a password." : "That's too short.";
  if (length > maxPasswordLength) return `That's too long: ${maxPasswordLength} characters is the most.`;
  return undefined;
}
