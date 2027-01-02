# mdview

A terminal markdown renderer and pager: give it markdown files, or pipe markdown to it, and read it with colours,
syntax-highlighted code and Unicode decorations.

```sh
mdview README.md
```

![mdview paging a demo document: headings, a table, a quotation and highlighted Rust code](docs/pager.png)

<sub>[`docs/demo.md`](docs/demo.md), an invented document, in the dark theme. With the light theme, searching
for "alert":</sub>

![mdview in the light theme with a search match highlighted](docs/search.png)

## Install

You need macOS or Linux. Windows is not supported.

**Prebuilt binary.** Download the archive for your platform from the newest `mdview` release on the
[releases page](https://github.com/scottlandon/development-tools/releases)
(`aarch64-apple-darwin` = Apple silicon, `x86_64-apple-darwin` = Intel Mac, and the two `linux-musl`
builds for x86-64 and arm64 Linux). If there is no `mdview` release there yet, install from source, below. Check the
download against `SHA256SUMS`, unpack, and put `mdview` on your `PATH`:

```sh
shasum -a 256 -c --ignore-missing SHA256SUMS
tar xzf mdview-*-aarch64-apple-darwin.tar.gz
mkdir -p ~/.local/bin && install -m 755 mdview-*/mdview ~/.local/bin/
```

Each archive holds the binary, this README, `LICENSE`, `THIRD-PARTY-LICENSES.md` (the licence notices of the crates
compiled into it) and `NOTICES.md` (those of the syntax definitions and themes), and carries a signed build-provenance
attestation, so you can check it was built by this repo's release workflow from the tagged source: `gh attestation verify <archive> --repo scottlandon/development-tools`.

If you download in a browser on macOS, Gatekeeper quarantines the unsigned binary; clear it with
`xattr -d com.apple.quarantine ~/.local/bin/mdview` (downloads via `curl` or `gh` aren't affected).

**From source.** Needs a [Rust toolchain](https://rustup.rs), version 1.88 or newer:

```sh
cargo install --locked --git https://github.com/scottlandon/development-tools mdview
# or, from a clone of the repo:
cargo install --locked --path tools/mdview
```

## Quick start

```sh
mdview README.md                  # read a file
mdview *.md                       # several: :n and :p move between them
git show HEAD:README.md | mdview  # markdown from a pipe
mdview --follow notes.md          # keep it up to date while you edit
mdview --theme=light README.md    # if auto picks the wrong theme
```

| Key | Action |
|-----|--------|
| `Space` / `b` | Down / up one screen (`j` / `k` move a line) |
| `/text` | Search; then `Enter` |
| `n` / `N` | Next / previous match |
| `]` / `[` | Next / previous heading |
| `t` | Table of contents |
| `h` | Help, with all the keys |
| `q` | Quit |

## Features

- A full-screen [pager](#the-pager) with [search](#searching), heading jumps and a table of contents, which can
  [follow a file](#following-a-file) as it is written; or plain printing, into a pipe or a file
- Word wrapping to the terminal's width, which the pager follows when you resize the window. Continuation lines
  stay indented under their list item and keep a quotation's `│`; CJK characters and emoji count as two columns
- Headings shown as text, without their `#` marks and in the case you wrote them, told apart by style: levels one
  and two are bold and coloured with a `═` or `─` rule beneath, three is bold and coloured, four bold, five bold
  italic, and six grey italic. Without colour, levels three to six keep their `#` marks
- **Bold**, *italic*, ~~strikethrough~~ and `inline code`
- Syntax-highlighted fenced code blocks, for any language in
  [syntect](https://github.com/trishume/syntect)'s default set (Rust, Python, JavaScript, Go, Bash, JSON, YAML, SQL,
  C/C++ and more); other languages are shown as plain text
- Ordered and unordered lists, nested, and task lists (☑ / ☐)
- Blockquotes with a `│` prefix
- Tables in box-drawing borders, with aligned columns (`:---`, `:---:`, `---:`) and a bold header. A table that
  doesn't fit has its widest columns narrowed and cells cut short with `…`, one line per row
- Clickable [links](#links). Images are labelled `[image: alternative text] (url)`; with clickable links on, the
  label of a web image is itself the link and the address is left out
- Footnotes, shown as `[^1]` with their definitions where you wrote them
- Horizontal rules
- YAML (`---`) or TOML (`+++`) front matter at the start of a document is hidden
- Dark and light [themes](#themes), picked to suit the terminal's background, and Solarized ones
- Safe to point at a file you don't trust: control characters and escape sequences in the document, including ones
  written as entities such as `&#27;`, are shown as text (`^[`, `^G`, `<9B>`) instead of reaching your terminal.
  Characters that show nothing but change how the text reads are spelled out too, as `<U+202E>`: the ones that
  reorder text (bidirectional marks, embeddings, overrides and isolates), zero-width spaces and joiners, the
  byte-order mark and the invisible tag characters. A joiner is left alone between the letters of the scripts that
  need it and inside an emoji, and tags where they make a flag

## Usage

```
mdview [OPTIONS] [FILE...]
COMMAND | mdview [OPTIONS]
```

### Options

| Option | Meaning |
|--------|---------|
| `--color=auto\|always\|never` | `auto` (default) colours only when standard output is a terminal and `NO_COLOR` is unset or empty. Without colour there are no escape sequences at all, and the layout is the same, except that headings of levels three to six keep their `#` marks. `always` wins over `NO_COLOR`. |
| `--links=auto\|always\|never` | Clickable links; see [Links](#links). |
| `--theme=NAME` | `auto` (default), `dark`, `light`, `solarized-dark` or `solarized-light`; see [Themes](#themes). The `MDVIEW_THEME` environment variable sets it too; the flag wins. |
| `--pager` | Use the pager even for a document that fits on the screen. |
| `-P`, `--no-pager` | Never use the pager: print and exit. |
| `--follow` | Watch a file and show it again when it changes; see [Following a file](#following-a-file). |
| `--mouse` | Let the wheel scroll the pager; see [Mouse](#mouse). |
| `-h`, `--help` / `-V`, `--version` | Print help or the version. |

A value can also be given as the next argument (`--color never`). An unknown option or value, in `MDVIEW_THEME` too,
is an error (exit status 2).

### Files and pipes

```sh
mdview README.md CONTRIBUTING.md                # several files
curl -sL URL | mdview intro.md - outro.md       # - is standard input, among files
mdview README.md > out.txt                      # not a terminal: print plain text, no pager
mdview --color=always README.md | less -R       # keep the colours through a pipe
```

Files are opened for reading only. With no file, or for `-`, mdview reads standard input; `--` ends the options, for a
file whose name starts with `-`.

Like `cat`, a file that can't be read (missing, no permission, a directory, not UTF-8) is reported on standard error by
name, the others are still shown, and the exit status is 1. If none can be read, nothing is shown. The pager also puts
the first such complaint in its status bar.

With several inputs the pager shows one at a time, names it in the status bar as `name (2/3)`, and remembers your place
in each. Printed output (a pipe, say) has them all in order, each under a `==> name <==` line, as `head` does. A single
input has no such line.

Printed text is wrapped to the terminal's width, or to 80 columns if there is no terminal at all.

### The pager

In a terminal, mdview opens a full-screen pager, unless there is a single input that fits on the screen, which it
prints and leaves (like `less -F`). `--pager` opens the pager anyway, as does `--follow`, and `--no-pager` (`-P`)
never does. When standard output isn't a terminal, mdview always prints.

`Ctrl-Z` suspends the pager, and `fg` brings it back. The pager also puts the terminal back before it exits on
`SIGHUP`, `SIGINT`, `SIGQUIT` or `SIGTERM` (from `kill`, or closing the window), with the usual status of 128 plus the
signal's number. One that can't manage it within two seconds is killed regardless.

### Pager keys

`h` shows these in the pager, and `mdview --help` lists them.

| Key | Action |
|-----|--------|
| `j` / `k`, `↓` / `↑` | Scroll one line |
| `Space` / `f` / `PgDn` / `Ctrl-F` | Down one screen |
| `b` / `PgUp` / `Ctrl-B` | Up one screen |
| `d` / `u`, `Ctrl-D` / `Ctrl-U` | Down / up half a screen |
| `g` / `G`, `Home` / `End` | Jump to the start or end |
| `<` / `>`, `←` / `→` | Scroll long code lines sideways |
| `/text` / `?text` | Search forward / backward; see [Searching](#searching) |
| `n` / `N` | Repeat the search, the same way / the other way |
| `Esc` | Forget the search and stop highlighting its matches |
| `]` / `[` | Next / previous heading |
| `t` or `:toc` | Table of contents: movement keys choose, `Enter` jumps, `Esc`, `q` or `t` closes |
| `:n` / `:p` | Next / previous file |
| `h`, `F1` | Help (`q`, `Esc`, `h` or `F1` closes it) |
| `Ctrl-Z` | Suspend; `fg` comes back |
| `q`, `Ctrl-C` | Quit |
| `:` or `;` | Open the command line: `n`, `p`, `toc`, `q` (or `quit`), then `Enter`; `Esc` cancels |

The status bar ends with the heading of the section at the top of the screen.

### Searching

Type `/` (or `?` to look backward), the text, and `Enter`; `Backspace` edits and `Esc` cancels. The search is for
plain text, not a pattern. It ignores case unless what you typed has a capital in it. It looks at the text as it is on
screen, one line at a time: a phrase wrapped over two lines isn't found.
All matches are highlighted, the view jumps so that the next one is near the top, and past the last it carries on from
the other end, saying so. An empty `/` repeats the last search.

### Mouse

The wheel scrolls the pager if you start it with `--mouse`. It is off by default because capturing the mouse takes it
away from the terminal: selecting text and clicking links then usually need `Shift` held (`Option` in macOS
Terminal.app and iTerm2). Many terminals turn the wheel into arrow keys in full-screen programs anyway, so it may
scroll without the option.

### Following a file

`mdview --follow notes.md` opens the pager and shows the file again whenever it is written to, checking its size and
modification time twice a second. Your place is kept; at the end of the file, you stay at the end. If the file goes
away, as it may for a moment while an editor saves it, the last text stays up until it is back. With several files, the
one on screen is the one watched. It needs regular files and a terminal: standard input can't be followed, and
`--no-pager` can't be given with it.

### Links

Clickable links use [OSC 8](https://gist.github.com/egmontkob/eb114294efbcd5adb1944c9f3cb5feda) and need colour.
`--links=always` or `never` overrides the choice `auto` makes. With them on, a link's words are underlined and
clickable and its address is left out. The address is still shown, as `words (url)`:

- when links are off: output that isn't a terminal, no colour, or `--links=never`
- in terminals that would silently drop the link, which `auto` recognises: macOS Terminal.app, the Linux console,
  `TERM=dumb`, and inside tmux or screen. If your multiplexer passes OSC 8 through, use `--links=always`
- for anything that isn't an `http`, `https` or `mailto` address, such as a relative path or `#anchor`
- when the words look like an address that differs from where the link really goes: they have a scheme or start
  `www.`, or are a single word with a dot in it, like `example.com/login`, that names another host or has
  anything but ASCII in it

An unrecognised terminal without OSC 8 support would show only the words; `--links=never` brings the addresses back.

### Themes

| Theme | Colours |
|-------|---------|
| `dark` | Your terminal's own bright colours, for a dark background |
| `light` | Darker shades from the 256-colour table, for a light background |
| `solarized-dark`, `solarized-light` | [Solarized](https://ethanschoonover.com/solarized/)'s exact colours, code blocks included. They leave the background and the ordinary text as your terminal has them |
| `auto` (default) | `dark` or `light`, whichever suits your terminal's background |

Code is highlighted in 24-bit colour in every theme. The Solarized themes use it for everything else too, so they need
a terminal that has it.

`auto` never picks a Solarized theme: name it to use it.

To choose, `auto` goes by the first of these that answers:

1. The terminal, asked for its background colour (OSC 11). A light colour gets `light`. Most terminals answer at once,
   whether or not they know the question. For one that says nothing, mdview gives up after about a fifth of a second;
   a read already under way can stretch that to about 0.3 s.
2. The `COLORFGBG` environment variable, which some terminals set (`foreground;background`): a background of 7 or
   9–15 is light, 0–6 or 8 dark.
3. Otherwise, `dark`.

The terminal isn't asked if it is `TERM=dumb` or the Linux console, if mdview is a background job, or if you have
already typed something it hasn't read (which would otherwise be lost); steps 2 and 3 still apply. When output isn't a
terminal or colour is off, nothing is looked at and `auto` means `dark`, so `mdview --color=always … | less -R` is
dark unless you say otherwise. Inside tmux or screen the answer depends on the multiplexer.

If `auto` gets it wrong, name the theme: `--theme=light`, or `export MDVIEW_THEME=light` in your shell's startup file.

## Limitations

- Code blocks are not wrapped. When printing, long lines are left whole for your terminal to wrap; in the pager
  they are cut off at the right edge, marked with `›`, until you scroll sideways. All the code on screen moves
  together, and the rest stays where it is.
- Table cells are cut, not wrapped: widen the terminal to read the rest. An address after a link in a cell can
  be cut off with it.
- HTML is not interpreted. `<br>` starts a new line (it is a space in headings and table cells); every other tag,
  comment or block of HTML is shown as it is written, dimmed.
- Images are not displayed, only labelled.
- Long code is not all highlighted. A line of more than 2048 bytes is shown in one colour, and so is the rest of a
  document's code once its highlighting has taken a second, which only code written to be slow should.
- Only regular files are read, and nothing longer than 64 MiB, standard input included. A named pipe or a device is
  reported and passed over, except `/dev/stdin` and `/dev/fd/N`, so `mdview <(command)` works.
- Letters that look alike are not told apart. Invisible characters are [spelled out](#features) and a link whose
  words name another host shows its address, but `раураl.com` in Cyrillic letters reads as it is written unless it
  is a link's words, so don't rely on mdview alone to show you exactly what a hostile file says.
