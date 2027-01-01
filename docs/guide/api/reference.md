# API reference

The full reference is rendered from the server's OpenAPI document: **[open the API reference](openapi.html)**.

The document itself is [`openapi.json`](openapi.json), the same one a running server serves at `/openapi.json`. Generate a client from it, import it into an API tool, or read it with `jq`.

This site's reference is for the release it was published with. A server describes its own API at `/openapi.json`, so for another release, ask that server, or take `crates/server/openapi.json` from that release's source.
