# Migrations

Migrations are forward-only, plain SQL files in `crates/server/migrations/`, named `<UTC timestamp>_<what>.sql`. Create one with `scripts/new_migration.sh <what>` (lower case, words joined by `_`), and only that way: it creates the file and prints its path. They are embedded in the binary (`db::MIGRATOR`) and applied at startup. A migration that is on `dev` is never edited; fix it with a new one.

**Functions in the schema.** A function that a generated column, an index or a constraint uses has an SQL-standard body (`RETURN …` or `BEGIN ATOMIC … END`), never a string one: a dump is restored with an empty `search_path`, in which a string body finds nothing of ours, and the table isn't created. `tests/backup.rs` restores one (Tests).

**Numbering.** The version is the file name up to the first `_`, and the migrator refuses two files with one version, so parallel branches can clash (it happened twice, when round numbers were picked by hand).

- `scripts/new_migration.sh` numbers a migration with the current UTC time (`%Y%m%d%H%M%S`), so two sessions share a version only if they create one in the same second. Never pick or reserve a version by hand. Early migrations that are dated in the future stay as they are, since an applied one is never renamed; while `origin/dev` or the working tree has one dated later than now, the script instead numbers yours a random 1 to 300 seconds after the newest, and says so.
- If `dev` has passed it by the time it merges (a migration with the same or a later version landed first), merge `origin/dev` and renumber yours (`git mv`) after `dev`'s newest. It isn't on `dev` yet, so renaming it is safe; no `.sqlx/` data depends on the name.
- `scripts/migration_check.py` checks this. The project's CI runs it, and fails with a message naming both files and the `git mv` to run. On a branch it looks only at the migrations the branch adds, so a branch without one always passes. It also fails one that is future-dated: more than 10 minutes after both the branch head's commit time and the migration just below it, which the script's numbers never are. On `dev` and `main` it fails on any two files that share a version.
