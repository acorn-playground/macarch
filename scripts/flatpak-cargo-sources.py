#!/usr/bin/env python3
"""Writes Apps/LinuxArch/flatpak/cargo-sources.json: the crates in Cargo.lock,
for flatpak-builder to fetch, as its builds have no network. Run it after
changing Cargo.lock.
"""
import json
import pathlib
import tomllib

root = pathlib.Path(__file__).resolve().parent.parent
lock = tomllib.loads((root / "Cargo.lock").read_text())
sources = []
for crate in lock["package"]:
    if "checksum" not in crate:  # one of ours
        continue
    name, version, checksum = crate["name"], crate["version"], crate["checksum"]
    dest = f"cargo/vendor/{name}-{version}"
    sources += [
        {
            "type": "archive",
            "archive-type": "tar-gzip",
            "url": f"https://static.crates.io/crates/{name}/{name}-{version}.crate",
            "sha256": checksum,
            "dest": dest,
        },
        {
            "type": "inline",
            "contents": json.dumps({"package": checksum, "files": {}}),
            "dest": dest,
            "dest-filename": ".cargo-checksum.json",
        },
    ]
config = """[source.vendored-sources]
directory = "cargo/vendor"

[source.crates-io]
replace-with = "vendored-sources"
"""
sources.append({"type": "inline", "contents": config, "dest": "cargo", "dest-filename": "config.toml"})
out = root / "Apps/LinuxArch/flatpak/cargo-sources.json"
out.write_text(json.dumps(sources, indent=2) + "\n")
print(f"{out.relative_to(root)}: {(len(sources) - 1) // 2} crates")
