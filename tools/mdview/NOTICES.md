# Third-party notices for mdview: syntax definitions and themes

The `mdview` binary embeds the syntax definitions and colour themes that come with
[syntect](https://github.com/trishume/syntect) 5.3.0 as compiled data. They are the work of the projects below, under
their own licences. `THIRD-PARTY-LICENSES.md` covers the Rust crates in the binary, syntect's own code included.

## Syntax definitions

From Sublime Text's [Packages](https://github.com/sublimehq/Packages), at commit `fa6b8629c95041bf262d4c1dab95c456a0530122`:
ASP, ActionScript, AppleScript, Batch File, C#, C++, CSS, Clojure, D, Diff, Erlang, Go, Graphviz, Groovy, HTML,
Haskell, Java, JavaScript, LaTeX, Lisp, Lua, Makefile, Markdown, Matlab, OCaml, Objective-C, PHP, Pascal, Perl, Python,
R, Rails, Regular Expressions, reStructuredText, Ruby, Rust, SQL, Scala, ShellScript, TCL, Textile, XML and YAML.

Its licence:

```text
If not otherwise specified (see below), files in this repository fall under the following license:

    Permission to copy, use, modify, sell and distribute this
    software is granted. This software is provided "as is" without
    express or implied warranty, and with no claim as to its
    suitability for any purpose.

An exception is made for files in readable text which contain their own license information, or files where an
accompanying file exists (in the same directory) with a "-license" suffix added to the base-name name of the original
file, and an extension of txt, html, or similar. For example "tidy" is accompanied by "tidy-license.txt".
```

The definitions below are, or come from, work with its own MIT licence, whose text is at the [end](#the-mit-licence):

- YAML: Copyright (c) 2015 FichteFoll <fichtefoll2@googlemail.com>
- C#: Copyright (c) 2016 Sublime Text HQ Pty, @gwenzek, Matthew Winter @wintermi, Adam Lickel @lickel
- Rust: `Rust/LICENSE.txt` is the MIT permission notice, with no copyright line
- JavaScript, derived from [JavaScript Next](https://github.com/Benvie/JavaScriptNext.tmLanguage):
  Copyright (c) 2015 simonzack, zertosh, benvie
- CSS, derived from [Sublime-CSS3](https://github.com/i-akhmadullin/Sublime-CSS3) by i-akhmadullin, which declares the
  MIT licence in its `package.json`

## Themes

All are under the MIT licence, whose text is [below](#the-mit-licence).

- base16-eighties.dark, base16-mocha.dark, base16-ocean.dark and base16-ocean.light, from
  [Spacegray](https://github.com/kkga/spacegray): Copyright (c) 2013 Gadzhi Kharkharov
- The [Base16](https://github.com/chriskempson/base16) colour schemes those four are made from:
  Copyright (C) 2012 Chris Kempson
- [InspiredGitHub](https://github.com/sethlopezme/InspiredGitHub.tmtheme): Copyright 2015 Seth Lopez
- Solarized (dark) and Solarized (light), from [braver/Solarized](https://github.com/braver/Solarized):
  Copyright (c) 2016 Koen Lageveen
- The [Solarized](https://github.com/altercation/solarized) colour palette, which those two and mdview's own Solarized
  themes use: Copyright (c) 2011 Ethan Schoonover

## The MIT licence

```text
Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```
