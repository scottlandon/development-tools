# A search in the pager, light theme  ->  docs/search.png
# Regenerate every screenshot with scripts/screenshots.sh, run from the repo root.
Output target/screenshots/mdview-search.webm
Set Shell "bash"
Set Width 952
Set Height 568
Set FontSize 16
Set FontFamily "Menlo"
Set LetterSpacing 0
Set LineHeight 1.13
Set Padding 10
Set Margin 0
Set BorderRadius 14
Set Theme { "name": "light", "background": "#FFFFFF", "foreground": "#1F2933", "cursor": "#FFFFFF" }
Env COLORTERM "truecolor"
Hide
Type "cd tools/mdview/docs && clear && ../../../target/release/mdview --pager --color=always --links=always --theme=light demo.md"
Enter
Show
Wait+Screen /h for help/
Type "/alert"
Enter
Wait+Screen /with a match/
Sleep 2s
Screenshot tools/mdview/docs/search.png
Sleep 2s
Type "q"
Sleep 500ms
