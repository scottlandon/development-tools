# mdview

A terminal markdown renderer and pager: pipe markdown to it and read it with colours, syntax-highlighted code
and Unicode decorations.

```sh
mdview < README.md
```

## Install

You need macOS or Linux. Windows is not supported.

**Prebuilt binary.** Download the archive for your platform from the newest `mdview` release on the
[releases page](https://github.com/scottlandon/development-tools/releases)
(`aarch64-apple-darwin` = Apple silicon, `x86_64-apple-darwin` = Intel Mac, and the two `linux-musl`
builds for x86-64 and arm64 Linux). Check it against `SHA256SUMS`, unpack, and put `mdview` on your `PATH`:

```sh
shasum -a 256 -c --ignore-missing SHA256SUMS
tar xzf mdview-*-aarch64-apple-darwin.tar.gz
mkdir -p ~/.local/bin && install -m 755 mdview-*/mdview ~/.local/bin/
```

Each archive holds the binary, this README, `LICENSE` and `THIRD-PARTY-LICENSES.md` (the licence notices of the crates
compiled into it), and carries a signed build-provenance attestation, so you can check it was built by this repo's
release workflow from the tagged source: `gh attestation verify <archive> --repo scottlandon/development-tools`.

If you download in a browser on macOS, Gatekeeper quarantines the unsigned binary; clear it with
`xattr -d com.apple.quarantine ~/.local/bin/mdview` (downloads via `curl` or `gh` aren't affected).

**From source.** Needs a [Rust toolchain](https://rustup.rs), version 1.88 or newer:

```sh
cargo install --locked --git https://github.com/scottlandon/development-tools mdview
# or, from a clone of the repo:
cargo install --locked --path tools/mdview
```

## Usage

Markdown is read from standard input; there is no file argument.

```sh
mdview < README.md
cat README.md | mdview
mdview < README.md > out.txt   # not a terminal: print the rendered text, no pager
```

The printed text keeps its ANSI colour codes, so `mdview < README.md | less -R` works too. It is wrapped to the
terminal's width, or to 80 columns if there is no terminal at all.

`-h` / `--help` and `-V` / `--version` are the only options.

### Pager keys

| Key | Action |
|-----|--------|
| `j` / `k`, `↓` / `↑` | Scroll one line |
| `PgDn` / `PgUp` | Scroll one screen |
| `Home` / `End` | Jump to the start or end |
| `q`, `Ctrl-C` | Quit |
| `;` | Open the command line; `q` or `quit` then `Enter` quits, `Esc` cancels |

## Features

- Word wrapping to the terminal's width, which the pager follows when you resize the window. Continuation lines
  stay indented under their list item and keep a quotation's `│`; CJK characters and emoji count as two columns
- Headings with colour, bold and underline rules
- **Bold**, *italic*, ~~strikethrough~~ and `inline code`
- Syntax-highlighted fenced code blocks, for any language in
  [syntect](https://github.com/trishume/syntect)'s default set (Rust, Python, JavaScript, Go, Bash, JSON, YAML, SQL,
  C/C++ and more); other languages are shown as plain text
- Ordered and unordered lists, nested, and task lists (☑ / ☐)
- Blockquotes with a `│` prefix
- Links shown as `text (url)`
- Tables and horizontal rules

## Limitations

- Code blocks are not wrapped. When printing, long lines are left whole for your terminal to wrap; in the pager
  they are cut off at the right edge, marked with `›`, and there is no sideways scrolling.
- Table columns are not aligned. A row that doesn't fit continues, indented, on the next line.
- Control characters and escape sequences in the input reach your terminal unchanged, as with `cat`. Don't rely on
  mdview to make an untrusted file safe to display.
