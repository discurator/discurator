"""The docs site's book (docs/guide/, #787): every page is in SUMMARY.md, and every link resolves.

mdbook builds pages that SUMMARY.md leaves out without a word, and links to
files that aren't there without a warning, so this checks both. CI builds the
site itself (docs/build.sh).
"""
import json
import re
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
GUIDE = ROOT / "docs/guide"
LINK = re.compile(r"\]\(([^)\s]+)\)")
# Files the build puts beside the pages (docs/build.sh).
BUILT = {"api/openapi.html", "api/openapi.json"}


def pages():
    return sorted(p.relative_to(GUIDE).as_posix() for p in GUIDE.rglob("*.md") if p.name != "SUMMARY.md")


def summary_entries():
    return LINK.findall((GUIDE / "SUMMARY.md").read_text())


def test_summary_lists_every_page_once():
    entries = summary_entries()
    assert sorted(entries) == pages()
    assert len(entries) == len(set(entries))


def test_every_relative_link_resolves():
    broken = []
    for page in pages():
        for target in LINK.findall((GUIDE / page).read_text()):
            if re.match(r"^[a-z]+:", target) or target.startswith("#"):
                continue
            path = target.split("#", 1)[0]
            resolved = (GUIDE / page).parent / path
            relative = resolved.resolve().relative_to(GUIDE.resolve()).as_posix() \
                if GUIDE.resolve() in resolved.resolve().parents else None
            if not (resolved.exists() or relative in BUILT):
                broken.append(f"{page}: {target}")
    assert broken == []


def test_the_guide_credits_every_release_in_its_pictures():
    # The pictures are taken from the demo, whose covers' licences ask for it (#1115).
    credits = (GUIDE / "credits.md").read_text()
    for e in json.loads((ROOT / "crates/server/tests/fixtures/demo/credits.json").read_text()):
        for text in (f"[{e['title']}]({e['url']}) by {e['artist']}", f"[{e['licence']}]({e['licence_url']})", e["cover_by"] or ""):
            assert text in credits, f"{e['cover']}: {text}"
