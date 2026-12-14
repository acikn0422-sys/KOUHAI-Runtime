"""Validate actual B1–B3 outputs with the unchanged 001-A Schema and semantic checks.
Only fixed synthetic fixtures are emitted by the Rust example; nothing is published.
Requires the same Rust and jsonschema developer tools as the existing checks.
"""
import json
from pathlib import Path
import subprocess
from check_canonical_schema import semantic_check

ROOT = Path(__file__).resolve().parents[1]
result = subprocess.run(
    ["cargo", "run", "--offline", "--locked", "--quiet", "-p", "kouhai-bridge",
     "--example", "bridge001b_fixtures", "--", "--canonical"],
    cwd=ROOT, capture_output=True, check=True,
)
outputs = json.loads(result.stdout)
assert len(outputs) == 8
for output in outputs:
    semantic_check(output["canonical"])
print(f"PASS: {len(outputs)} actual importer fixture outputs satisfy frozen Schema and selected semantics")
