#!/bin/sh
# Gathers the licences of the crates the core uses into Licences/Rust crates.txt.
set -e
cd "$(dirname "$0")/.."
OUT="Licences/Rust crates.txt"
: > "$OUT"
cargo metadata --format-version 1 --filter-platform aarch64-apple-darwin | python3 -c '
import json, sys, os
m = json.load(sys.stdin)
for p in sorted(m["packages"], key=lambda p: p["name"]):
    if p["source"] is None: continue
    d = os.path.dirname(p["manifest_path"])
    print("=" * 72); print(p["name"], p["version"], "-", p["license"]); print("By", ", ".join(p["authors"]) or "its contributors"); print(p["repository"] or ""); print()
    # Where there is a choice, MIT.
    l = [f for f in sorted(os.listdir(d)) if f.lower().startswith(("licen", "copying")) and os.path.isfile(os.path.join(d, f))]
    l = [f for f in l if "mit" in f.lower()] or l
    for f in l: print(open(os.path.join(d, f), encoding="utf-8").read())
' > "$OUT"
echo "Wrote $OUT"
