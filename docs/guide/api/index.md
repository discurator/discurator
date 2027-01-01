# The REST API

Everything the web app does goes through the REST API under `/api`. Your own scripts can use it too. The server describes it in an OpenAPI 3.1 document, served at `/openapi.json` and rendered in the [API reference](reference.md).

## Signing in

A script signs in with an **API token**, made in the web app's **Settings › API tokens** and shown once. Send it as a bearer token:

```bash
curl -fsS -H "Authorization: Bearer dsp_…" https://discurator.example.org/api/me
```

A token acts as the User who made it, with what that User may do. When it's made, it gets its Token scopes, which can't be changed afterwards:
- **API**, for the REST API, or **MCP**, for the MCP server ([Optional features](../server/optional.md)), or both;
- optionally **Read-only**, which refuses anything but reading.

A token can be revoked in the same place.

## Versions and what they promise

The API has the server's version: the API of Discurator 1.10.0 is API 1.10.0. There's one API at a time, with no `/v1` in its paths. The OpenAPI document's `info.version` is its major version.

**Within a major version, the API only grows.** A minor or patch release may add:
- an endpoint, or a method on a path;
- an optional request field, query parameter or header;
- a field in a response;
- a value of an enum a response carries.

Anything else is a breaking change, made only in a major release, whose notes say what changed and what to do. Breaking changes include:
- a new required field or parameter;
- a removed or renamed endpoint, field, parameter or enum value;
- a changed type or format;
- a narrowed range of values a request may use;
- a changed meaning, such as a different default.

**Deprecated first.** Anything that will be removed is marked `deprecated` in the OpenAPI document, with what to use instead, and named in the release notes of the release that deprecates it. It keeps working for at least one minor release, and goes only in the next major. So a script written for any release of a major keeps working against every later release of it.

**Your part.** Ignore response fields you don't know, and treat an enum value you don't know as "something else" rather than an error. That's what lets the API add them without breaking you. If you generate a client from the OpenAPI document, generate it from a release's document (each release's `crates/server/openapi.json`, or its server's `/openapi.json`), not from a development build.

**Which server you're talking to.** `/healthz` reports the server's version without signing in. `GET /api/version` has it too, and lists the server's Capabilities, stable names for features a client may check for before using them.

## Live updates

`GET /api/events` is a server-sent event stream of what changed, which the web app follows to stay current. A script can follow it too, with the same token.
