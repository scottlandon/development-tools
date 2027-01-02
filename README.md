# development-tools

[![CI](https://github.com/scottlandon/development-tools/actions/workflows/ci.yml/badge.svg)](https://github.com/scottlandon/development-tools/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

A collection of small, fast developer tools, written in Rust and built as a single Cargo workspace.
Each tool lives in its own crate under [`tools/`](tools) and ships as a standalone binary.

## Tools

| Tool | What it does |
|------|--------------|
| [`cc-usage`](tools/cc-usage) | A responsive terminal UI for your daily [Claude Code](https://claude.com/claude-code) token usage and API-equivalent cost: daily chart and table, per-model / per-project / per-session breakdowns, and a live tokens-per-minute graph. It re-flows to whatever size pane you run it in. |
| [`mdview`](tools/mdview) | A terminal markdown renderer and pager: read markdown files or piped markdown with colours, syntax-highlighted code blocks, search and heading navigation. |

![cc-usage showing a daily cost chart and table](tools/cc-usage/docs/daily.png)

<sub>Synthetic demo data (`cc-usage --demo`), not real usage.</sub>

Four colour themes (`--theme`, or `a` / `A` in the TUI); [details](tools/cc-usage/README.md#themes):

| **Mainframe** (default) | **Amber** |
|---|---|
| ![Live view in Mainframe, the default theme](tools/cc-usage/docs/live.png) | ![Projects view in Amber](tools/cc-usage/docs/amber.png) |
| **Catppuccin** | **Daylight** |
| ![Models view in Catppuccin Mocha](tools/cc-usage/docs/catppuccin.png) | ![Daily view in Daylight, the light theme](tools/cc-usage/docs/daylight.png) |

More will land here over time.

## Install

**Prebuilt binary** (macOS and Linux, Apple silicon / Intel / arm64 / x86-64): each tool is released separately, so
find the newest release of the one you want on the
[releases page](https://github.com/scottlandon/development-tools/releases), download the archive for your platform,
check it against `SHA256SUMS` (or with `gh attestation verify`), unpack it, and put the binary on your `PATH`.

**From source** with a [Rust toolchain](https://rustup.rs) (1.88 or newer; the workspace uses the 2024 edition):

```sh
cargo install --locked --git https://github.com/scottlandon/development-tools cc-usage   # or mdview
```

or from a clone: `cargo install --locked --path tools/cc-usage` (or `scripts/install.sh`, which builds in release mode
and copies the binary to `~/.local/bin`), or `cargo run --release -p cc-usage -- --demo` to try it on synthetic data
without installing.

Every tool has its own README with usage, flags and details.

## Platforms

macOS and Linux. CI builds and tests on both, and releases ship for Apple silicon, Intel Mac, and
x86-64 / arm64 Linux. Windows is not supported yet.

## Privacy

The tools run entirely on your machine. `cc-usage` only reads: it opens Claude Code's `*.jsonl` transcripts
(by default under `~/.claude/projects`) and nothing else, keeps only token counts, model names, timestamps, project
folder names and a fast-mode yes/no flag per message, writes no files, and makes no network connections. Tests and CI
enforce this.
[Details and a way to verify it yourself](tools/cc-usage/README.md#what-it-reads-exactly).

`mdview` reads only standard input and the files you name on its command line (and, from your terminal, your keys and
its background colour), and writes to your terminal; it writes no files and makes no network connections.

## Repository layout

```
.
├── Cargo.toml          workspace manifest (members = tools/*) and shared lints
├── Cargo.lock          committed, so binary builds are reproducible
├── rust-toolchain.toml dev toolchain (stable + rustfmt + clippy)
├── rustfmt.toml        shared formatting rules
├── clippy.toml         clippy settings (allows unwrap / expect in tests; lint levels are in Cargo.toml)
├── deny.toml           dependency policy (advisories, licences, sources, no network crates)
├── about.toml          cargo-about config for the third-party licence notices in release archives
├── about.hbs           template for those notices
├── LICENSE             MIT
├── scripts/            install.sh (build and install a tool), screenshots.sh (regenerate the README images)
├── .github/            CI, release and price-check workflows, Dependabot, issue / PR templates
└── tools/
    ├── cc-usage/       one crate per tool
    └── mdview/
```

## Development

```sh
cargo fmt --all                                 # format
cargo clippy --workspace --all-targets          # lint (kept warning-free)
cargo test --workspace                          # test
cargo deny check                                # advisories, licences (needs cargo-deny)
cargo build --release                           # optimised binaries in target/release/
```

To add a tool: `cargo new tools/<name>`. The workspace picks up `tools/*` automatically, and the new
crate can inherit the shared `edition`, `rust-version` and `license` with
`edition.workspace = true` etc. Give it its own `version`: tools are released separately. Lints are configured once in `[workspace.lints]` in the root `Cargo.toml`
(clippy pedantic plus a few restriction lints, `unsafe` forbidden); a new tool's `Cargo.toml` must opt in
with `[lints]` and `workspace = true`.

## Contributing

Issues and pull requests are welcome; see [CONTRIBUTING.md](CONTRIBUTING.md). Please report security
problems privately, as described in [SECURITY.md](SECURITY.md).

## License

[MIT](LICENSE) © 2026 Scott Landon

Release binaries include `THIRD-PARTY-LICENSES.md` for the crates compiled into them.
