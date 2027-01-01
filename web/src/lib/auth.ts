// Signing in and out (ADR 0005). People sign in through the server's OIDC
// routes; debug servers started with `DISCURATOR_DEV_SIGN_IN=true` also take
// `POST /api/auth/dev-login`, which isn't in the OpenAPI document, so it is
// called with plain fetch here.

import { guide } from "@/lib/guide";

/** Whether an error from the generated client is the server's 401. */
export function isUnauthenticated(error: unknown): boolean {
  return (
    typeof error === "object" &&
    error !== null &&
    "code" in error &&
    error.code === "unauthenticated"
  );
}

/**
 * `path` if it is a path on this app, else `/`. The server checks
 * `return_to` the same way; this keeps a crafted `?redirect=` from sending
 * anyone elsewhere after the dev sign-in, which doesn't go through it.
 */
export function localPath(path: unknown): string {
  return typeof path === "string" &&
    path.startsWith("/") &&
    !path.startsWith("//") &&
    !path.includes("\\")
    ? path
    : "/";
}

/** The guide's page on HTTPS, and on doing without it on a home network. */
export const plainHttpGuide = `${guide}/server/reverse-proxy.html`;

/**
 * Whether this browser drops the server's `Secure` cookies: the page came
 * over plain HTTP, and not from a loopback address, which browsers trust as
 * they do HTTPS.
 */
export function dropsSecureCookies(): boolean {
  return window.location.protocol === "http:" && !window.isSecureContext;
}

const devLogin = "/api/auth/dev-login";

/**
 * Whether the server offers the dev sign-in. Asks with a body it rejects, so
 * nobody gets signed in: 400 means the route is there and on.
 */
export async function hasDevSignIn(): Promise<boolean> {
  try {
    const response = await fetch(devLogin, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ probe: true }),
    });
    return response.status === 400;
  } catch {
    return false;
  }
}

/** Sign in as `name` through the dev sign-in, as an Administrator or not. */
export async function devSignIn(name: string, admin: boolean): Promise<void> {
  const subject =
    name
      .trim()
      .toLowerCase()
      .replace(/[^a-z0-9]+/g, "-")
      .replace(/^-|-$/g, "") || "dev";
  const response = await fetch(devLogin, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ subject, name: name.trim() || "Dev", is_admin: admin }),
  });
  if (!response.ok) {
    throw new Error(`The dev sign-in answered ${response.status}.`);
  }
}
