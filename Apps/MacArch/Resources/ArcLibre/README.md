# ArcLibre

ArcLibre is a free ROM for the Acorn Archimedes, restored from Acorn's
publicly released RISC OS source (the cleaned RISC OS 3.60 cohort, under the
Apache License 2.0), with RISC OS 3.11 compatibility as its aim. MacArch
includes it so that it works without one of Acorn's ROMs. This is release
0.10.0 (7 Dec 2026), in its two forms.

- `arclibre-0.10.0-2mb.rom`: the 2 MB ROM, for any Archimedes. SHA-256
  `2f1919688bb80a738745e6fd0c8d10ece6f91948502810c73b4cc40c8d12a711`.
- `arclibre-0.10.0-2mb-extras.adf`: an 800K floppy with what the 2 MB ROM has
  no room for: DOSFS, !Alarm and !Printers, with !System and !Scrap. SHA-256
  `be13d01d9da20fbe953796db097363451f8ff52b6baaf0b88d9269db8f40b8b7`.
- `arclibre-0.10.0-4mb.rom`: the 4 MB ROM, with DOSFS, Alarm and printing
  built in, for the A5000, A3010, A3020 and A4000 (the earlier machines'
  sockets take at most 2 MB). SHA-256
  `c359020f9218f4955935e3a2c3572e7aea1085e78dbb0c1b0c812f7d1caa7b2a`.
- `LICENSE-Apache-2.0`: the licence of the RISC OS sources and of
  ArcLibre's own code.
- `LICENSE-FPEmulator`: the floating point emulator's ARM Limited BSD
  notice and its Apache-2.0 terms.
- `LICENSE-Squash-BSD3`: the Squash compressor's BSD notice.
- `LICENSING.md`: where each component came from, with its exact upstream
  revision, and what was changed.

Source: https://github.com/acorn-playground/arclibre

To update it, build and package an ArcLibre release (its
`dist/arclibre-VERSION` folder), then run
`scripts/update-arclibre.sh VERSION PATH-TO-ARCLIBRE` from MacArch's root,
and put the new SHA-256s in `ROMImporter.known` and here.
