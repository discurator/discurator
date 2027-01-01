# Layout

- `src/routes/` holds the routes, file-based. The router plugin writes `src/routeTree.gen.ts` whenever `vite` runs; commit it with the routes.
- Routes get the `QueryClient` through the router context (`__root.tsx`), so a loader or a `beforeLoad` guard can fetch through the cache.
- The components are Kumimono's, the UI kit (`web/vendor/`), and the Boundary rule (`eslint.config.js`) keeps markup, classes, stylesheets and the Kit's private libraries out of `src/`. No file is excepted.
- Dependencies are pinned exactly (`.npmrc`). TypeScript stays on 6.x: the client generator needs the compiler API, which TypeScript 7 doesn't have yet.
