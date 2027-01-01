# Dev database

The server and its tests need PostgreSQL 18. A throwaway one in Docker:

```bash
docker run -d --name discurator-dev-pg -p 127.0.0.1:55432:5432 \
  -e POSTGRES_USER=discurator -e POSTGRES_PASSWORD=discurator -e POSTGRES_DB=discurator \
  postgres:18
export DATABASE_URL=postgres://discurator:discurator@127.0.0.1:55432/discurator
```

`#[sqlx::test]` reads `DATABASE_URL` and creates a fresh database per test on that server, so the user needs `CREATEDB`. The container's user is a superuser. The server reads its own URL from `DISCURATOR_DATABASE_URL` (see Configuration).

## A container for the tests alone

The tests can use the dev database's server. A server of their own that doesn't wait for the disk (`fsync=off`) runs the whole suite much faster, though, since each test's 100 or so migrations otherwise wait for the disk one by one, and every dropped database waits for what the other tests have written. With nextest and 10 tests at a time, the suite took 369 s instead of 954 on one machine. `cargo test` runs four at a time, so it takes longer either way (Tests).

```bash
docker run -d --name discurator-test-pg -p 127.0.0.1:55433:5432 \
  -e POSTGRES_USER=discurator -e POSTGRES_PASSWORD=discurator -e POSTGRES_DB=discurator \
  postgres:18 -c fsync=off
DATABASE_URL=postgres://discurator:discurator@127.0.0.1:55433/discurator \
  DISCURATOR_TEST_PG_CONTAINER=discurator-test-pg cargo test --workspace
```

**Never turn `fsync` off on a server that holds data you want to keep**, the dev database above included: if the machine crashes or loses power, every database on that server can be damaged beyond repair. A test's database is made for it and dropped, so nothing is lost there but the run. `DISCURATOR_TEST_PG_CONTAINER` tells the backup test which container has `pg_dump` (Tests). CI's `rust` job turns `fsync` off on its own server, which goes with the job.
