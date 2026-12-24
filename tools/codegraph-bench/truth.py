#!/usr/bin/env python3
"""Hold what the codegraph index answers against rust-analyzer (t-5970).

The index links names by spelling alone. rust-analyzer's LSIF knows, for every
identifier in a Rust workspace, the definition it resolves to — so it is the
ground truth for the index's links (`index_cost links`): when the index says
file F uses file G, or test T uses F, does F really depend on G (some
identifier in F resolves to a definition in G)?

    rust-analyzer lsif <snapshot>/zo-ide > truth.lsif
    index_cost links --workspace <snapshot> --cache-dir <c> > links.json
    tools/codegraph-bench/truth.py --lsif truth.lsif --root <snapshot> \\
        --links links.json

Only Rust files the LSIF covers are judged; everything else is counted as not
judged.
"""

from __future__ import annotations

import argparse
import json
import sys
from collections import defaultdict
from pathlib import Path
from urllib.parse import urlparse
from urllib.request import url2pathname


class Lsif:
    """The part of an LSIF dump this script reads: which definition every
    range resolves to, and where every range starts."""

    def __init__(self) -> None:
        self.documents: dict[int, str] = {}
        self.range_start: dict[int, tuple[int, int]] = {}
        self.range_document: dict[int, int] = {}
        self.range_result: dict[int, int] = {}
        self.result_definition: dict[int, int] = {}
        self.definition_results: set[int] = set()
        self.definition_items: dict[int, list[int]] = defaultdict(list)

    @classmethod
    def read(cls, lines, root: Path) -> "Lsif":
        lsif = cls()
        for line in lines:
            lsif.take(json.loads(line), root)
        return lsif

    def take(self, element: dict, root: Path) -> None:
        label = element.get("label")
        if element.get("type") == "vertex":
            if label == "document":
                path = Path(url2pathname(urlparse(element["uri"]).path))
                try:
                    self.documents[element["id"]] = path.relative_to(root).as_posix()
                except ValueError:
                    pass
            elif label == "range":
                start = element["start"]
                self.range_start[element["id"]] = (start["line"], start["character"])
            elif label == "definitionResult":
                self.definition_results.add(element["id"])
            return
        if label == "contains":
            for range_id in element["inVs"]:
                self.range_document[range_id] = element["outV"]
        elif label == "next":
            self.range_result[element["outV"]] = element["inV"]
        elif label == "textDocument/definition":
            self.result_definition[element["outV"]] = element["inV"]
        elif label == "item" and element["outV"] in self.definition_results:
            self.definition_items[element["outV"]].extend(element["inVs"])

    def location(self, range_id: int) -> tuple[str, int, int] | None:
        document = self.documents.get(self.range_document.get(range_id))
        if document is None:
            return None
        line, character = self.range_start[range_id]
        return document, line, character

    def definitions(self, range_id: int) -> set[tuple[str, int, int]]:
        result = self.result_definition.get(self.range_result.get(range_id))
        found = set()
        for target in self.definition_items.get(result, ()):
            location = self.location(target)
            if location is not None:
                found.add(location)
        return found

    def dependencies(self) -> dict[str, set[str]]:
        """File → the other files some identifier in it resolves into."""
        depends: dict[str, set[str]] = defaultdict(set)
        for range_id in self.range_start:
            location = self.location(range_id)
            if location is None:
                continue
            for target, _, _ in self.definitions(range_id):
                if target != location[0]:
                    depends[location[0]].add(target)
        return depends


def precision(confirmed: int, total: int) -> float | None:
    return None if total == 0 else confirmed / total


def judge_links(links: dict, lsif: Lsif) -> dict:
    """Precision of `uses` links and of test `used_by` links, and the share
    of each file's real dependencies its `uses` found."""
    covered = set(lsif.documents.values())
    depends = lsif.dependencies()
    tally = defaultdict(int)
    files_with = defaultdict(int)
    judged_files = 0
    dependencies = found_dependencies = 0
    for entry in links["files"]:
        source = entry["file"]
        if source not in covered:
            continue
        judged_files += 1
        uses = [linked for linked in entry["uses"] if linked["file"] in covered]
        tests = [linked for linked in entry["used_by"]
                 if linked["test"] and linked["file"] in covered]
        files_with["uses"] += bool(uses)
        files_with["tests"] += bool(tests)
        real = depends.get(source, set()) & covered
        dependencies += len(real)
        found_dependencies += len(real & {linked["file"] for linked in uses})
        for linked in uses:
            tally["uses", linked["file"] in depends.get(source, ())] += 1
        for linked in tests:
            tally["tests", source in depends.get(linked["file"], ())] += 1
    report = {
        "judged_files": judged_files,
        "files_with": dict(files_with),
        "uses_recall": precision(found_dependencies, dependencies),
    }
    for relation in ("uses", "tests"):
        confirmed = tally[relation, True]
        total = confirmed + tally[relation, False]
        report[relation] = {
            "links": total,
            "confirmed": confirmed,
            "precision": precision(confirmed, total),
        }
    return report


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--lsif", required=True, type=Path)
    parser.add_argument("--root", required=True, type=Path,
                        help="the snapshot the index and the LSIF were both made from")
    parser.add_argument("--links", required=True, type=Path, help="`index_cost links` output")
    parser.add_argument("--out", type=Path, help="write the report as JSON")
    arguments = parser.parse_args(argv)
    root = arguments.root.resolve()
    with arguments.lsif.open() as lines:
        lsif = Lsif.read(lines, root)
    report = {
        "lsif_documents": len(lsif.documents),
        "links": judge_links(json.loads(arguments.links.read_text()), lsif),
    }
    text = json.dumps(report, indent=2, ensure_ascii=False)
    if arguments.out:
        arguments.out.write_text(text + "\n")
    print(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
