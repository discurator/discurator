"""scripts/migration_check.py: migration versions that clash with dev's (#282)."""
import importlib.util
import subprocess
from pathlib import Path

import pytest

_spec = importlib.util.spec_from_file_location(
    "migration_check", Path(__file__).resolve().parent.parent / "migration_check.py")
mc = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(mc)

NOW = 20261112120000
# HEAD's commit time: late enough that only the future-dated tests have one.
LATE = 20261120000000
DEV = ["20261113120000_discogs_pull.sql", "20261113130000_tag_hashes.sql"]


def problems(head, dev=DEV, start=None, commit=LATE):
    return mc.branch_problems(head, dev, set(DEV if start is None else start), NOW, commit)


def test_version_is_the_prefix():
    assert mc.version("20261113130000_tag_hashes.sql") == 20261113130000
    assert mc.version("20261113130000_x.up.sql") == 20261113130000
    assert mc.version("20261113130000_x.down.sql") is None
    assert mc.version("README.md") is None


def test_a_branch_that_adds_nothing_passes():
    assert problems(DEV) == []


def test_a_branch_behind_dev_that_adds_nothing_passes():
    # dev renumbered a file the branch still has under its old name (#277).
    old = ["20261113120000_discogs_pull.sql", "20261113130000_tag_hashes.sql",
           "20261113130000_staged_extras.sql"]
    dev = [*DEV, "20261113140000_staged_extras.sql"]
    assert problems(old, dev=dev, start=old) == []


def test_a_later_migration_passes():
    assert problems([*DEV, "20261113160000_new.sql"]) == []


def test_same_version_as_dev_names_both_files():
    lines = problems(["20261113120000_discogs_pull.sql", "20261113130000_staged_extras.sql"],
                     start=["20261113120000_discogs_pull.sql"])
    text = "\n".join(lines)
    assert ("crates/server/migrations/20261113130000_staged_extras.sql (this branch) has "
            "version 20261113130000, as crates/server/migrations/20261113130000_tag_hashes.sql "
            "(on dev) does.") in text
    assert ("git mv crates/server/migrations/20261113130000_staged_extras.sql "
            "crates/server/migrations/20261113130001_staged_extras.sql") in text


def test_below_dev_newest_names_it():
    lines = problems(["20261113120000_discogs_pull.sql", "20261113125000_x.sql"],
                     start=["20261113120000_discogs_pull.sql"])
    assert any("20261113125000_x.sql (this branch) is numbered at or below "
               "crates/server/migrations/20261113130000_tag_hashes.sql, the newest on dev"
               in line for line in lines)


def test_two_added_with_one_version_report_once():
    lines = problems([*DEV, "20261113160000_a.sql", "20261113160000_b.sql"])
    clashes = [line for line in lines if "has version" in line]
    assert clashes == ["  crates/server/migrations/20261113160000_a.sql (this branch) has version "
                       "20261113160000, as crates/server/migrations/20261113160000_b.sql "
                       "(this branch) does."]


def test_suggestions_are_free_and_after_now():
    lines = mc.branch_problems([*DEV, "20261113130000_a.sql", "20261113120000_b.sql"],
                               DEV, set(), 20261120000000, LATE)
    moves = [line.split()[-1] for line in lines if "git mv" in line]
    assert moves == ["crates/server/migrations/20261120000000_b.sql",
                     "crates/server/migrations/20261120000001_a.sql"]


# --- future-dated migrations (#294) ----------------------------------------

def test_a_future_dated_migration_fails():
    # Committed at 13:30, dev's newest 13:00, the migration a round 16:00.
    lines = problems([*DEV, "20261113160000_new.sql"], commit=20261113133000)
    text = "\n".join(lines)
    assert ("crates/server/migrations/20261113160000_new.sql (this branch) is dated in the "
            "future: more than 10 minutes after both its commit (20261113133000) and the "
            "migration below it.") in text
    assert "scripts/new_migration.sh" in text
    # The suggestion is now (NOW is earlier than dev's newest: after that).
    assert ("git mv crates/server/migrations/20261113160000_new.sql "
            "crates/server/migrations/20261113130001_new.sql") in text


def test_within_the_margin_of_the_commit_passes():
    assert problems([*DEV, "20261113134000_new.sql"], commit=20261113133000) == []
    assert problems([*DEV, "20261113134001_new.sql"], commit=20261113133000) != []


def test_just_after_a_future_dated_one_on_dev_passes():
    # dev's newest (13:00) is later than the commit (12:00), as --new's spread
    # puts a new one a few seconds after it.
    assert problems([*DEV, "20261113130412_new.sql"], commit=20261112120000) == []
    assert problems([*DEV, "20261113140000_new.sql"], commit=20261112120000) != []


def test_a_chain_of_new_ones_counts_from_the_one_below():
    head = [*DEV, "20261113130300_a.sql", "20261113130700_b.sql", "20261113131200_c.sql"]
    assert problems(head, commit=20261112120000) == []


def test_new_version():
    assert mc.new_version(20261113140000, {20261113130000}, 7) == 20261113140000
    assert mc.new_version(20261113140000, set(), 7) == 20261113140000
    # Dated later than now: a few seconds after the newest, across a minute.
    assert mc.new_version(20261112120000, {20261113130000, 20261113125958}, 7) \
        == 20261113130007
    assert mc.new_version(20261113125959, {20261113125959}, 3) == 20261113130002


def test_new_creates_the_file(repo, capsys):
    (repo / mc.MIGRATIONS).mkdir(parents=True)
    assert mc.main(["--new", "rip_sessions"]) == 0
    out = capsys.readouterr()
    path = out.out.strip()
    name = Path(path).name
    assert path.startswith(mc.MIGRATIONS + "/") and name.endswith("_rip_sessions.sql")
    age = mc._when(mc.now_version()) - mc._when(mc.version(name))
    assert 0 <= age.total_seconds() < 60
    assert (repo / path).read_text() == "-- rip sessions\n"
    assert "Couldn't read dev" in out.err  # no origin here
    assert mc.main(["--new", "Bad-Name"]) == 2


def test_tree_duplicates():
    assert mc.tree_problems(DEV) == []
    lines = mc.tree_problems([*DEV, "20261113130000_staged_extras.sql"])
    assert ("  crates/server/migrations/20261113130000_staged_extras.sql and "
            "crates/server/migrations/20261113130000_tag_hashes.sql share version "
            "20261113130000.") in lines


# --- against a real repository ---------------------------------------------

def _git(repo, *args):
    subprocess.run(["git", "-C", str(repo), *args], check=True, capture_output=True)


def _add(repo, name, message):
    d = repo / mc.MIGRATIONS
    d.mkdir(parents=True, exist_ok=True)
    (d / name).write_text("select 1;\n")
    _git(repo, "add", ".")
    _git(repo, "commit", "-qm", message)


@pytest.fixture
def repo(tmp_path, monkeypatch):
    _git(tmp_path, "init", "-q", "-b", "dev")
    _git(tmp_path, "config", "user.name", "t")
    _git(tmp_path, "config", "user.email", "t@localhost")
    (tmp_path / "README.md").write_text("x\n")
    _git(tmp_path, "add", ".")
    _git(tmp_path, "commit", "-qm", "root")
    monkeypatch.chdir(tmp_path)
    # Commits from after the migrations below, which aren't future-dated then.
    monkeypatch.setenv("GIT_COMMITTER_DATE", "2026-11-14T00:00:00Z")
    return tmp_path


def test_branches_that_raced(repo, capsys):
    # Two branches from one dev each add version 130000; one merges first.
    _git(repo, "checkout", "-qb", "a")
    _add(repo, "20261113130000_tag_hashes.sql", "a")
    _git(repo, "checkout", "-q", "dev")
    _git(repo, "checkout", "-qb", "b")
    _add(repo, "20261113130000_staged_extras.sql", "b")
    assert mc.main(["--base", "dev"]) == 0
    _git(repo, "checkout", "-q", "dev")
    _git(repo, "merge", "-q", "--ff-only", "a")
    _git(repo, "checkout", "-q", "b")
    assert mc.main(["--base", "dev"]) == 1
    err = capsys.readouterr().err
    assert "20261113130000_staged_extras.sql (this branch)" in err
    assert "20261113130000_tag_hashes.sql (on dev)" in err


def test_a_future_dated_one_fails_against_its_commit_time(repo, monkeypatch, capsys):
    _git(repo, "checkout", "-qb", "a")
    monkeypatch.setenv("GIT_COMMITTER_DATE", "2026-11-13T15:00:00Z")
    _add(repo, "20261113160000_reserved.sql", "a")
    assert mc.main(["--base", "dev"]) == 1
    assert "(this branch) is dated in the future" in capsys.readouterr().err
    # Committed again five minutes before it: within the margin.
    monkeypatch.setenv("GIT_COMMITTER_DATE", "2026-11-13T15:55:00Z")
    _git(repo, "commit", "-q", "--amend", "--no-edit")
    assert mc.main(["--base", "dev"]) == 0


def test_ci_output(repo, monkeypatch, tmp_path_factory):
    out = tmp_path_factory.mktemp("out") / "github_output"
    monkeypatch.setenv("GITHUB_OUTPUT", str(out))
    monkeypatch.setenv("REF", "refs/heads/dev")
    _add(repo, "20261113130000_a.sql", "a")
    _add(repo, "20261113130000_b.sql", "b")
    assert mc.main(["--ci"]) == 0
    text = out.read_text()
    assert text.startswith("migrations<<EOF_")
    assert "20261113130000_a.sql and crates/server/migrations/20261113130000_b.sql" in text


def test_ci_passes_when_git_fails(repo, monkeypatch, tmp_path_factory):
    # No origin/dev here: the check can't run, so it reports nothing.
    out = tmp_path_factory.mktemp("out") / "github_output"
    monkeypatch.setenv("GITHUB_OUTPUT", str(out))
    monkeypatch.setenv("REF", "refs/heads/issue-1-x")
    assert mc.main(["--ci"]) == 0
    lines = out.read_text().splitlines()
    assert len(lines) == 3 and lines[1] == ""
