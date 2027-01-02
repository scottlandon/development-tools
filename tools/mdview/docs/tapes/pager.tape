# The pager, dark theme, at the top of docs/demo.md  ->  docs/pager.png
# Regenerate every screenshot with scripts/screenshots.sh, run from the repo root.
# The dark theme takes its colours from the terminal, so the whole palette is set here.
Output target/screenshots/mdview-pager.webm
Set Shell "bash"
Set Width 952
Set Height 712
Set FontSize 16
Set FontFamily "Menlo"
Set LetterSpacing 0
Set LineHeight 1.13
Set Padding 10
Set Margin 0
Set BorderRadius 14
Set Theme { "name": "dark", "background": "#16181D", "foreground": "#D8DEE9", "cursor": "#16181D", "black": "#16181D", "red": "#BF616A", "green": "#A3BE8C", "yellow": "#EBCB8B", "blue": "#81A1C1", "magenta": "#B48EAD", "cyan": "#88C0D0", "white": "#C0C5CE", "brightBlack": "#6B7385", "brightRed": "#D57780", "brightGreen": "#B5D19C", "brightYellow": "#F5D99A", "brightBlue": "#93B3D3", "brightMagenta": "#D3A4CC", "brightCyan": "#9BD6E3", "brightWhite": "#ECEFF4" }
Env COLORTERM "truecolor"
Hide
Type "cd tools/mdview/docs && clear && ../../../target/release/mdview --pager --color=always --links=always --theme=dark demo.md"
Enter
Show
Wait+Screen /h for help/
Sleep 2s
Screenshot tools/mdview/docs/pager.png
Sleep 2s
Type "q"
Sleep 500ms
