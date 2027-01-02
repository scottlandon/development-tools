# Welcome to mdview

A terminal **markdown** renderer written in *Rust*.

## Features

- Full **bold** and *italic* support
- Inline `code` highlighting
- [Links with URLs](https://example.com)
- Task lists

## Code Blocks

```rust
fn main() {
    println!("Hello, mdview!");
}
```

```bash
cat README.md | mdview
```

## Lists

Unordered:

- First item
- Second item
  - Nested item
  - Another nested item
- Third item

Ordered:

1. Step one
2. Step two
3. Step three

## Task List

- [x] Parse markdown
- [x] Render headers
- [ ] Add syntax highlighting

## Blockquotes

> This is a blockquote.
> It can span multiple lines.

## Horizontal Rule

---

## Text Styles

This has **bold text**, *italic text*, ~~strikethrough~~, and `inline code`.

**Bold with a [link inside](https://rust-lang.org) works too.**
