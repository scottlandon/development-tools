# mdview

A terminal markdown renderer. Pipe any markdown file to it and get formatted output with colors, syntax highlighting, and Unicode decorations.

## Install

```bash
cargo build --release
cp target/release/mdview ~/.local/bin/
```

The binary is installed to `~/.local/bin/mdview`. Make sure `~/.local/bin` is on your `PATH` (it is by default on most modern macOS/Linux setups).

## Usage

```bash
cat README.md | mdview
mdview < README.md
```

## Features

- Headings with color, bold, and underline rules
- **Bold**, *italic*, ~~strikethrough~~, and `inline code`
- Syntax-highlighted fenced code blocks (Rust, Python, JS, TS, Go, Bash, JSON, YAML, SQL, C/C++, and more)
- Ordered and unordered lists with nesting
- Task lists (☑ / ☐)
- Blockquotes with `│` prefix
- Links rendered as `text (url)`
- Tables
- Horizontal rules

## Supported Languages

Any language recognized by syntect's default syntax set. Common tokens: `rust`, `python`, `py`, `javascript`, `js`, `typescript`, `ts`, `go`, `bash`, `sh`, `json`, `yaml`, `yml`, `toml`, `sql`, `html`, `css`, `c`, `cpp`.

Unlisted or unknown language tags fall back to plain text.
