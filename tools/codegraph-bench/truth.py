#!/usr/bin/env python3
"""Hold what the codegraph index answers against rust-analyzer (t-5970).

The index links names by spelling alone. rust-analyzer's LSIF knows, for every
identifier in a Rust workspace, the definition it resolves to — so it is the
ground truth for two questions the index's users act on:

- **links** (`index_cost links`): when the index says file F uses file G, or
  test T uses F, does F really depend on G (some identifier in F resolves to a
  definition in G)? Precision over every link, and over the eight per list a
  neighbour line can show.
- **neighbours** (`runtime --test neighbours_measure`): of the imports and
  tests a read's neighbour line lists — the text's own, then the index's
  under the same per-relation cap — how many are real, and how many real
  dependencies each finds.

    rust-analyzer lsif <snapshot>/zo-ide > truth.lsif
    index_cost links --workspace <snapshot> --cache-dir <c> > links.json
    ZO_MEASURE_NEIGHBOURS_ROOT=<snapshot> ZO_MEASURE_NEIGHBOURS_FILES=<list> \\
    ZO_MEASURE_NEIGHBOURS_OUT=neighbours.json \\
        cargo test -p runtime --test neighbours_measure -- --ignored
    tools/codegraph-bench/truth.py --lsif truth.lsif --root <snapshot> \\
        --links links.json --neighbours neighbours.json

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

# How many of one relation a neighbour line can show (runtime
# file_neighbours: MAX_PER_RELATION) — the cut the "shown" precision uses.
SHOWN_PER_RELATION = 8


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
    """Precision of `uses` links and of test `used_by` links, all and shown,
    and the share of each file's real dependencies its `uses` found."""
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
        for rank, linked in enumerate(uses):
            hit = linked["file"] in depends.get(source, ())
            tally["uses", "all", hit] += 1
            if rank < SHOWN_PER_RELATION:
                tally["uses", "shown", hit] += 1
        for rank, linked in enumerate(tests):
            hit = source in depends.get(linked["file"], ())
            tally["tests", "all", hit] += 1
            if rank < SHOWN_PER_RELATION:
                tally["tests", "shown", hit] += 1
    report = {
        "judged_files": judged_files,
        "files_with": dict(files_with),
        "uses_recall": precision(found_dependencies, dependencies),
    }
    for relation in ("uses", "tests"):
        for cut in ("all", "shown"):
            confirmed = tally[relation, cut, True]
            total = confirmed + tally[relation, cut, False]
            report[f"{relation}_{cut}"] = {
                "links": total,
                "confirmed": confirmed,
                "precision": precision(confirmed, total),
            }
    return report


def judge_neighbours(texts: dict, links: dict, lsif: Lsif) -> dict:
    """The neighbour line before (the text's own imports and tests) and after
    (then the index's, up to the per-relation cap), against LSIF: precision,
    recall of each file's real dependencies, and files the index added a
    real neighbour to."""
    covered = set(lsif.documents.values())
    depends = lsif.dependencies()
    index_by_file = {entry["file"]: entry for entry in links["files"]}
    tally = defaultdict(int)
    for entry in texts["files"]:
        source = entry["file"]
        if source not in covered:
            continue
        tally["files"] += 1
        real = depends.get(source, set()) & covered
        texts_imports = [n["path"] for n in entry["neighbours"] if n["relation"] == "imports"]
        texts_tests = [n["path"] for n in entry["neighbours"] if n["relation"] == "tests"]
        indexed = index_by_file.get(source, {"uses": [], "used_by": []})
        added_imports = [linked["file"] for linked in indexed["uses"]
                         if linked["file"] not in texts_imports]
        added_tests = [linked["file"] for linked in indexed["used_by"]
                       if linked["test"] and linked["file"] not in texts_tests]
        stages = {
            "before": (texts_imports, texts_tests),
            "after": (
                (texts_imports + added_imports)[:max(SHOWN_PER_RELATION, len(texts_imports))],
                (texts_tests + added_tests)[:max(SHOWN_PER_RELATION, len(texts_tests))],
            ),
        }
        for stage, (imports, tests) in stages.items():
            judged_imports = [path for path in imports if path in covered]
            judged_tests = [path for path in tests if path in covered]
            tally[stage, "imports"] += len(judged_imports)
            tally[stage, "imports_true"] += sum(path in real for path in judged_imports)
            tally[stage, "tests"] += len(judged_tests)
            tally[stage, "tests_true"] += sum(
                source in depends.get(path, set()) for path in judged_tests
            )
            tally[stage, "dependencies"] += len(real)
            tally[stage, "dependencies_found"] += len(real & set(judged_imports))
        before_true = {path for path in stages["before"][0] if path in real}
        after_true = {path for path in stages["after"][0] if path in real}
        after_tests_true = {
            path for path in stages["after"][1] if source in depends.get(path, set())
        }
        before_tests_true = {
            path for path in stages["before"][1] if source in depends.get(path, set())
        }
        tally["files_gaining"] += bool(after_true - before_true or after_tests_true - before_tests_true)
    report = {"judged_files": tally["files"], "files_gaining_a_real_neighbour": tally["files_gaining"]}
    for stage in ("before", "after"):
        report[stage] = {
            "imports": tally[stage, "imports"],
            "imports_precision": precision(tally[stage, "imports_true"], tally[stage, "imports"]),
            "dependency_recall": precision(
                tally[stage, "dependencies_found"], tally[stage, "dependencies"]
            ),
            "tests": tally[stage, "tests"],
            "tests_precision": precision(tally[stage, "tests_true"], tally[stage, "tests"]),
            "real_tests": tally[stage, "tests_true"],
        }
    return report


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--lsif", required=True, type=Path)
    parser.add_argument("--root", required=True, type=Path,
                        help="the snapshot the index and the LSIF were both made from")
    parser.add_argument("--links", type=Path, help="`index_cost links` output")
    parser.add_argument("--neighbours", type=Path,
                        help="`runtime --test neighbours_measure` output (needs --links)")
    parser.add_argument("--out", type=Path, help="write the report as JSON")
    arguments = parser.parse_args(argv)
    root = arguments.root.resolve()
    with arguments.lsif.open() as lines:
        lsif = Lsif.read(lines, root)
    report = {"lsif_documents": len(lsif.documents)}
    if arguments.links:
        links = json.loads(arguments.links.read_text())
        report["links"] = judge_links(links, lsif)
        if arguments.neighbours:
            report["neighbours"] = judge_neighbours(
                json.loads(arguments.neighbours.read_text()), links, lsif
            )
    text = json.dumps(report, indent=2, ensure_ascii=False)
    if arguments.out:
        arguments.out.write_text(text + "\n")
    print(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
