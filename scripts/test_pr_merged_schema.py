"""Validate the shipped PR queries against GitHub's pinned GHES 3.13 SDL.

Run with graphql-core==3.2.7 installed; --schema permits fully offline validation.
Only SDL is downloaded, hash-checked and parsed; provider code is never imported.
"""

import argparse
import ast
import hashlib
from pathlib import Path
import sys
import urllib.request

from graphql import build_schema, parse, validate


ROOT = Path(__file__).resolve().parents[1]
VERSION = "3.13"
REVISION = "c03ab141635cd1334ca0b59d51f2a92deeb19aac"
SCHEMA_URL = (
    f"https://raw.githubusercontent.com/github/docs/{REVISION}/"
    f"src/graphql/data/ghes-{VERSION}/schema.docs-enterprise.graphql"
)
SCHEMA_SHA256 = "372ab4c6849e8855b2d0898b0ab9abedda282be41cf4d0112e205186c74ed4b1"
QUERY_NAMES = ("RESOLVE_QUERY", "PR_QUERY", "THREAD_QUERY", "COMMIT_QUERY", "HISTORY_QUERY")
MAX_SCHEMA_BYTES = 10_000_000


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--schema", type=Path, help="Read the pinned SDL locally; no network")
    args = parser.parse_args()
    if args.schema is not None:
        content = args.schema.read_bytes()
    else:
        path = ROOT / "target/ghes-schema" / f"{VERSION}.graphql"
        if path.exists():
            content = path.read_bytes()
        else:
            with urllib.request.urlopen(SCHEMA_URL, timeout=30) as response:
                content = response.read(MAX_SCHEMA_BYTES + 1)
            if len(content) > MAX_SCHEMA_BYTES:
                raise ValueError("Schema exceeds download limit")
            if hashlib.sha256(content).hexdigest() != SCHEMA_SHA256:
                raise ValueError("Official schema SHA-256 mismatch")
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(content)
    digest = hashlib.sha256(content).hexdigest()
    if digest != SCHEMA_SHA256:
        raise ValueError("Schema SHA-256 mismatch")
    schema = build_schema(content.decode("utf-8"))
    source = ast.parse((ROOT / "bundles/standard/bin/pr-merged").read_text())
    queries = {}
    for node in source.body:
        if isinstance(node, ast.Assign):
            for target in node.targets:
                if isinstance(target, ast.Name) and target.id in QUERY_NAMES:
                    if target.id in queries:
                        raise ValueError(f"Duplicate query constant: {target.id}")
                    queries[target.id] = ast.literal_eval(node.value)
    failed = False
    for name in QUERY_NAMES:
        if name not in queries:
            raise ValueError(f"Missing query constant: {name}")
        document = parse(queries[name])
        errors = validate(schema, document)
        if errors:
            failed = True
            print(f"{name}: FAIL", file=sys.stderr)
            for error in errors:
                print(error, file=sys.stderr)
        else:
            print(f"{name}: PASS (GHES {VERSION})")
    print(f"Schema SHA-256: {digest}")
    return int(failed)


if __name__ == "__main__":
    sys.exit(main())
