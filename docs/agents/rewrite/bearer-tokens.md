# Bearer tokens (`token.rs`)

Anything a program authenticates with as `Authorization: Bearer <token>` (Agent tokens and Users' API tokens) is generated, shown and checked by `crate::token`. It isn't tied to any table: each kind of token keeps its own table and a `token::Kind` with its own prefix.

- **A kind.** `pub const TOKEN: Kind = Kind::new("dsa_");` (Agents, in `agents.rs`; API tokens are `dsp_`, in `personal_tokens.rs`). Prefixes end in `_` and can't be the start of another kind's. A token is the prefix and 43 base64url characters (32 bytes from the OS's CSPRNG), so scanners and people can spot it, and tell kinds apart.
- **Issuing.** `KIND.generate()` returns an `Issued { token: Plaintext, hash: Hash }`. Store `hash.as_bytes()` in a `bytea NOT NULL UNIQUE` column and return `token.into_string()` in that one response, documented as shown once. `Plaintext`'s `Debug` hides it. Regenerating is generating again and overwriting the hash, which is what invalidates the old token.
- **Checking.** `token::bearer(&headers)` reads the header; `KIND.hash(presented)` gives the `Hash` to look up with an equality match, or `None` for anything that isn't well-formed or is another kind's (answer `ApiError::InvalidToken` without touching the database). The hash is SHA-256: the tokens are random, so there is nothing to brute-force and no need for a slow hash.
- **Errors.** A missing, malformed, unknown or regenerated token is `ApiError::InvalidToken`: 401, code `unauthenticated`, with `WWW-Authenticate: Bearer`. A real token whose owner may not act (a disabled Agent) is 403 `Forbidden`, so the program can say why.
- **Extractor.** Wrap the lookup in an extractor, as `agents::AuthenticatedAgent` does, and give the route `security(("<scheme>" = []))` with a bearer scheme registered in `openapi.rs` (`agent_token` for Agents).
- Session cookies use the same `token::random` and `token::hash`, without a prefix.
