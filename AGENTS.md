# western-digital-wd1770

> Read [`PRINCIPLES.md`](PRINCIPLES.md) first. [`MANIFESTO.md`](MANIFESTO.md) is why the project exists.

The Western Digital WD1770 floppy disk controller and its WD177x/179x relatives. It moved out of
[emu198x/emu198x](https://github.com/emu198x/emu198x) with its history under that
repository's [workspace-shape decision](https://github.com/emu198x/emu198x/blob/main/decisions/workspace-shape.md),
and is published so machines and siblings take it from crates.io.

## Binding rules

Emu198x's [RULES.md](https://github.com/emu198x/emu198x/blob/main/RULES.md)
requires cycle-accurate CPUs at their evidence-backed native granularity,
and accurate hardware signals and timing. Preserve bus ownership, contention,
DMA, interrupt ordering, held signal values and access side effects.

Bus traits, callbacks, read/write methods and public pin fields are permitted
when they preserve that behaviour. The blanket interface-shape ban was retired
on 2026-10-28; see the
[current bus-interface decision](https://github.com/emu198x/emu198x/blob/main/decisions/cpu-bus-interface.md).
An interface shape alone neither proves accuracy nor justifies a rewrite.

## Working here

- Rust pinned in `rust-toolchain.toml`. Before pushing: `cargo fmt --all --check`,
  `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`.
- Hardware facts cite the published source by name: title, publisher or author,
  year, and page or section. Never cite a path into the private reference
  library, and never another emulator's code.
- Record a hardware finding beside the code it describes. Unresolved: an issue
  on `emu198x/emu198x` with this repository's `chip:` label, and a line under
  Uncertainties in the README that links it. Settled: the test that pins it,
  with the published source in its header; where sources disagree, a README
  line saying which one the crate follows. Too long for either: a page in
  `docs/`, linked from the README. A rule that binds how this repository is
  built goes in its own `RULES.md`, with the reasoning in the commit and pull
  request; this repository adds no `decisions/` files. A rule that binds
  several families is a decision in `emu198x/emu198x`'s `decisions/`.
- Land work through pull requests, rebase-merged. Every commit subject and PR
  title is a conventional commit; `feat`, `fix`, `perf` and `revert` earn a release.
- A change to the public API is a change for every machine that uses it. Say what
  an existing caller has to do.
