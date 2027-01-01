# Dev server

Run the API server first (`docs/agents/rewrite/tests.md`), then:

```bash
npm --prefix web ci
npm --prefix web run dev
```

The app is on http://localhost:5173. Vite proxies `/api`, `/healthz` and `/openapi.json` to the server on `127.0.0.1:8080` (set `DISCURATOR_API` to point it elsewhere), so the app and the API share an origin and the session cookie needs no CORS. `vite preview` proxies the same way.
