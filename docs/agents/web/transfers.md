# Transfers

A Holding copied or moved to another Media library, or a Rip going into another Agent's library (the server's side is `docs/agents/rewrite/transfers.md`). On one Agent the files are linked or copied in place. Between two they go through the server's spool, and wait while either Agent is offline. Everything here is an Administrator's. The design's choices are in `docs/agents/web-design.md`, "Bulk jobs, Jobs and Transfers".

- **Jobs › Transfers** (`routes/_app/jobs/transfers.tsx`, Jobs' third section tab): `GET /api/transfers`, by time.
  - Views and filter: Active (copying, removing), Finished (succeeded, cancelled), Failed and All, a quick filter, with the filter field, Filters and sort that every list of work has (`docs/agents/web/jobs.md`) and a Columns menu.
  - Each row has its Holding's folder (`useTransferFolders`, one `GET /api/holdings/{id}` per Holding, cached) and kind ("Copy · on nas", "Move · between Agents").
  - It shows where it's going and from, and its progress in files. A row opens (the `ListView`'s `details`) to the rest: the bytes placed, between Agents how many are at the server, and the whole of why it waits or failed.
  - While it waits, its state names what for (`waiting_on`: "Waiting for Agent", "Waiting for space", "Waiting for its hours"), and Why has the rest (`waiting_for`); a failure shows its `error`.
  - Retry is the button of a failed one. Stop Transfer, in the More menu and on phones in what the row opens to, appears while it copies or removes, and not once a move has switched, nor for a Mirror's (the server refuses both). It asks first, with what happens to the files.
- **One Holding** (`components/transfers/transfer-one.tsx`): "Copy to another Media library…" and "Move to another Media library…" in a Holding's menu on its Release's Files tab (and its Sheet), with these steps:
  - The dialog asks for the library (`TransferChoices`, shared with the picks bar's dialog in `components/bulk/start.tsx`), and for a move what becomes of files left behind.
  - It then makes a bulk job of one, as the API makes every copy and move, and shows its dry run inline: the folder in each library and how many files.
  - "Copy N files" executes it, and a toast links to Transfers. Closed before that, the dry run is discarded.
- **Many Holdings** are copied or moved from the picks bar, as bulk jobs (`docs/agents/web/bulk-jobs.md`). Their items show each Transfer's state.
- **Status bar** (`components/transfers/tasks.ts`): a task per Transfer copying or removing, "Copying 2014 - Ghost Notes to Lossless · 15 of 24 files". Waiting for an offline Agent is shown muted (as `queued`), since it isn't waiting for the User.
- **Live.** `transfer_changed` refetches the lists, the Transfer and both libraries' Holdings; `holdings_changed` the Release's.
- **Tests.** `e2e/media-libraries.spec.ts` mocks `GET /api/transfers` (waiting, failed with Retry, done, stopped). `e2e/files.spec.ts` copies a Holding through its dry run of one, with the bulk job mocked.
