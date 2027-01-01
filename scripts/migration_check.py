#!/usr/bin/env python3
"""Migration versions that would clash with dev's (#282).

    scripts/migration_check.py [--base REV] [--fetch]   a branch, against dev
    scripts/migration_check.py --tree                   duplicates anywhere in HEAD
    scripts/migration_check.py --ci                     CI's `prepare` job
    scripts/migration_check.py --new NAME               create a migration
                                                        (scripts/new_migration.sh)

A migration's version is its file name up to the first `_`
(crates/server/migrations/<version>_<what>.sql), and the migrator fails on
two files with one version. A branch's new migrations must also be numbered
after every one already on dev (docs/agents/rewrite/migrations.md).

Against dev (the default) it looks only at the migrations the branch adds:
those in HEAD that neither the merge base with REV (default origin/dev) nor
REV itself has. One fails when it shares its version with another file, in
HEAD or on REV, or when it is numbered at or below REV's newest, or when it is
future-dated (#294): later than both HEAD's commit time and the migration just
below it by more than MARGIN. One that --new numbered never is, so this
catches a hand-picked round number in the future. A branch that adds no
migration always passes. --fetch first fetches dev into origin/dev.

--new NAME creates crates/server/migrations/<version>_NAME.sql and prints its
path. The version is the current UTC time, or, while a migration on origin/dev
or in the working tree is dated later than that (those predate #294 and stay
as they are), a random 1 to SPREAD seconds after the newest, so that two
sessions are unlikely to pick the same one.

--tree fails on any two files in HEAD that share a version, which is what
dev and main check: nothing is "added" there.

--ci reads REF: --tree on dev and main, against origin/dev (which the
checkout fetched) on any other branch. It writes what it finds to
$GITHUB_OUTPUT as `migrations` (empty when all is well) and exits 0, so that
`changes` stays green and the rust job, a required check, fails with the
message. An error in the check itself is printed and passes.

Exits 0 when all is well, 1 when a version clashes, 2 when git fails.
Standard library only.
"""
import argparse
import datetime
import os
import re
import secrets
import subprocess
import sys

MIGRATIONS = "crates/server/migrations"
NAME_RE = re.compile(r"^(\d+)_.*\.sql$")
WHAT_RE = re.compile(r"^[a-z0-9]+(_[a-z0-9]+)*$")
# How far after HEAD's commit time (or the migration just below it) a new
# migration may be dated: room for clock skew, not for a reservation.
MARGIN = datetime.timedelta(minutes=10)
# --new's spread, in seconds, after a migration dated later than now.
SPREAD = 300
VERSION_FORMAT = "%Y%m%d%H%M%S"


class CheckError(Exception):
    pass


# --- pure logic (unit-tested) ----------------------------------------------

def version(name):
    """The migration's version, or None for a file that isn't one (a
    reversible migration's `.down.sql` shares its `.up.sql`'s version)."""
    m = NAME_RE.match(name)
    if not m or name.endswith(".down.sql"):
        return None
    return int(m.group(1))


def _when(v):
    return datetime.datetime.strptime(str(v), VERSION_FORMAT)


def _version_at(when):
    return int(when.strftime(VERSION_FORMAT))


def _path(name):
    return f"{MIGRATIONS}/{name}"


def _versions(names):
    return {n: version(n) for n in names if version(n) is not None}


def branch_problems(head, dev, start, now, commit):
    """What is wrong with the migrations a branch adds.

    head, dev and start are the migration file names in HEAD, on dev's tip and
    at the merge base. now is the version a new migration would get now (the
    current UTC time), and commit is HEAD's commit time as a version. Returns
    one line per problem, then what to do, or []."""
    head_v, dev_v = _versions(head), _versions(dev)
    added = sorted(n for n in head_v if n not in start and n not in dev_v)
    if not added:
        return []
    newest = max(dev_v, key=lambda n: (dev_v[n], n)) if dev_v else None
    others = {**dev_v, **head_v}

    lines, renames, reported = [], [], set()
    for a in added:
        v = head_v[a]
        same = sorted(n for n, w in others.items() if w == v and n != a)
        pair = frozenset([a, *same])
        if same and pair in reported:
            continue
        if same:
            reported.add(pair)
            where = ", ".join(f"{_path(n)} ({'on dev' if n in dev_v else 'this branch'})"
                              for n in same)
            lines.append(f"{_path(a)} (this branch) has version {v}, as {where} does.")
        elif newest is not None and v <= dev_v[newest]:
            lines.append(f"{_path(a)} (this branch) is numbered at or below "
                         f"{_path(newest)}, the newest on dev.")
        elif _future(v, commit, [w for n, w in others.items() if n != a]):
            lines.append(f"{_path(a)} (this branch) is dated in the future: more than "
                         f"{int(MARGIN.total_seconds() // 60)} minutes after both its "
                         f"commit ({commit}) and the migration below it.")
        else:
            continue
        renames.append(a)
    if not lines:
        return []

    # Free versions, after every one in sight but those being renamed (a
    # future-dated one would drag the suggestions into the future with it).
    taken = set(others.values())
    floor = max([now - 1, *(w for n, w in others.items() if n not in renames)])
    advice = []
    for a in renames:
        floor += 1
        while floor in taken:
            floor += 1
        what = a.split("_", 1)[1]
        advice.append(f"  git mv {_path(a)} {_path(f'{floor}_{what}')}")
    return [
        "Migration versions clash with dev:",
        *(f"  {line}" for line in lines),
        "Merge origin/dev, then number the branch's migrations after dev's newest,",
        "with the current UTC time, as scripts/new_migration.sh does",
        "(docs/agents/rewrite/migrations.md), for example:",
        *advice,
    ]


def _future(v, commit, others):
    """Whether version v is more than MARGIN after both the commit and the
    next lower of the others."""
    floor = max([commit, *(w for w in others if w < v)])
    try:
        return _when(v) - _when(floor) > MARGIN
    except ValueError:  # not a timestamp: nothing to compare it with
        return False


def new_version(now, taken, spread):
    """The version --new gives: now, unless a taken one is as late or later;
    then spread seconds after the newest taken."""
    newest = max(taken, default=None)
    if newest is None or now > newest:
        return now
    return _version_at(_when(newest) + datetime.timedelta(seconds=spread))


def tree_problems(head):
    """Any two migration files in one tree that share a version."""
    by_version = {}
    for n, v in sorted(_versions(head).items()):
        by_version.setdefault(v, []).append(n)
    lines = [f"  {' and '.join(_path(n) for n in names)} share version {v}."
             for v, names in sorted(by_version.items()) if len(names) > 1]
    if not lines:
        return []
    return [
        "Migration versions clash:",
        *lines,
        "The migrator fails on both. Renumber the one that landed last, after the",
        "newest migration (docs/agents/rewrite/migrations.md).",
    ]


def now_version(when=None):
    when = when or datetime.datetime.now(datetime.timezone.utc)
    return _version_at(when)


# --- git -------------------------------------------------------------------

def git(*args):
    r = subprocess.run(["git", *args], capture_output=True, text=True)
    if r.returncode != 0:
        raise CheckError(f"git {' '.join(args)}: {r.stderr.strip() or r.returncode}")
    return r.stdout


def migrations_at(rev):
    out = git("ls-tree", "--name-only", f"{rev}:{MIGRATIONS}") if _has_dir(rev) else ""
    return out.split()


def _has_dir(rev):
    r = subprocess.run(["git", "cat-file", "-e", f"{rev}:{MIGRATIONS}"], capture_output=True)
    return r.returncode == 0


def commit_version(rev="HEAD"):
    stamp = int(git("log", "-1", "--format=%ct", rev).strip())
    return now_version(datetime.datetime.fromtimestamp(stamp, datetime.timezone.utc))


def check_branch(base):
    start = git("merge-base", "HEAD", base).strip()
    return branch_problems(migrations_at("HEAD"), migrations_at(base),
                           set(migrations_at(start)), now_version(), commit_version())


def create(what):
    """Create --new's migration file; returns its path."""
    if not WHAT_RE.match(what):
        raise CheckError(f"{what!r}: name it in lower case, words joined by _ "
                         "(for example rip_sessions)")
    top = git("rev-parse", "--show-toplevel").strip()
    names = os.listdir(os.path.join(top, MIGRATIONS))
    try:  # and dev's: it may have one this branch hasn't merged yet
        fetch_dev()
        names += migrations_at("origin/dev")
    except CheckError as e:
        print(f"Couldn't read dev, so numbering after the migrations here: {e}",
              file=sys.stderr)
    taken = set(_versions(names).values())
    now = now_version()
    v = new_version(now, taken, 1 + secrets.randbelow(SPREAD))
    if v != now:
        print(f"A migration is already dated {max(taken)}, later than now ({now}), "
              f"so this one is {v}, a random 1 to {SPREAD} seconds after it.", file=sys.stderr)
    path = os.path.join(top, MIGRATIONS, f"{v}_{what}.sql")
    with open(path, "x", encoding="utf-8") as f:
        f.write(f"-- {what.replace('_', ' ')}\n")
    return os.path.relpath(path)


def check_tree():
    return tree_problems(migrations_at("HEAD"))


def fetch_dev():
    git("fetch", "-q", "origin", "+refs/heads/dev:refs/remotes/origin/dev")


# --- entry points ----------------------------------------------------------

def run_ci():
    ref = os.environ.get("REF", "")
    on_tree = ref in ("refs/heads/dev", "refs/heads/main")
    try:
        lines = check_tree() if on_tree else check_branch("origin/dev")
    except CheckError as e:
        print(f"The migration check couldn't run, so it passes: {e}")
        lines = []
    message = "\n".join(lines)
    print(message or ("No two migrations share a version." if on_tree
                      else "No migration this branch adds clashes with dev's."))
    if lines:
        print("The rust job fails with this message.")
    out = os.environ.get("GITHUB_OUTPUT")
    if out:
        delim = f"EOF_{secrets.token_hex(8)}"
        with open(out, "a", encoding="utf-8") as f:
            f.write(f"migrations<<{delim}\n{message}\n{delim}\n")
    return 0


def main(argv=None):
    p = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    p.add_argument("--base", default="origin/dev", help="dev's tip (default origin/dev)")
    p.add_argument("--fetch", action="store_true", help="fetch dev into origin/dev first")
    mode = p.add_mutually_exclusive_group()
    mode.add_argument("--tree", action="store_true", help="any duplicate version in HEAD")
    mode.add_argument("--ci", action="store_true", help="CI's prepare job (reads REF)")
    mode.add_argument("--new", metavar="NAME", help="create a migration, print its path")
    args = p.parse_args(argv)

    if args.ci:
        return run_ci()
    if args.new is not None:
        try:
            print(create(args.new))
        except (CheckError, OSError) as e:
            print(f"migration_check.py: {e}", file=sys.stderr)
            return 2
        return 0
    try:
        if args.fetch:
            fetch_dev()
        lines = check_tree() if args.tree else check_branch(args.base)
    except CheckError as e:
        print(f"migration_check.py: {e}", file=sys.stderr)
        return 2
    if lines:
        print("\n".join(lines), file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
