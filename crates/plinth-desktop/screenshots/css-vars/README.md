# The two spots an undefined custom property had emptied

Both declarations named a custom property that nothing in the tree defines, so each one was dropped whole at
computed-value time and the property fell back to its initial value. `tools/test-css-vars-defined.mjs` now fails on
either coming back; these shots are what the two rules looked like before and after.

| File | What the rule draws | Undefined name | Replaced with |
|---|---|---|---|
| `ui/css/chat.css` `.chat-voice-row` | The composer's status strip: the voice pack downloading, or a dictation error with its buttons | `--space-6` | `--space-8` |
| `ui/css/live.css` `.live-source-link`, `.live-source-title` | The web-search sources in a Live conversation record: the linked title, the snippet and the URL under it | `--type-item` | `--type-body` |

`--space-6` is not a step of the scale: DESIGN.md sets the steps at 4, 8, 10, 12, 14, 16, 18, 20, 22, 26, 34, and
`design/tokens/tokens.css` carries `--space-2/4/8/10/…` with no 6. `--space-8` is the step the same file already
pairs with `--space-10` for this kind of bordered notice row (`.chat-pi-notice`, `.chat-tool-undo-note`).
`--type-item` is not a type token either; the scale has `--type-item-title` (600 17px/1.25) and `--type-body`
(400 15px/1.4). A source title is running text under a `.live-history-row` that is already `--type-body`, with its
snippet and URL one step down at `--type-meta`, and the app's own inline link button (`button.link` in
`ui/css/desktop.css`) is `font: inherit` for the same reason, so `--type-body` is the token that was meant.

## What the shots show

| Screenshot | Before | After |
|---|---|---|
| `chat-voice-row-light.png`, `chat-voice-row-dark.png` | `padding: 0px`, row 38px tall: the icon, the line and the button sit on the border, because the one `padding` shorthand carried both lengths | `padding: 8px 10px`, row 54px tall |
| `live-sources-light.png`, `live-sources-dark.png` | `font-size: 15px`, `font-weight: 400`, `line-height: 21px` — what the row inherits, because the invalid `font` shorthand was ignored | the same three numbers, and the two files are byte-identical: this fix names the token that was already rendering |

The second pair being identical is the honest result, not a missing shot: `font: var(--type-item)` was inert, and the
value it inherited happened to be `--type-body`. `md5sum before/live-sources-*.png after/live-sources-*.png` agrees.
What the fix removes is the dependence on whatever an ancestor sets, so the declaration no longer survives or breaks
with a change one level up.

## Run it

```sh
cd crates/plinth-desktop
# one tree in, one tree out: run it against the fix and against the commit before it
PLINTH_PLAYWRIGHT_FROM=<a package.json next to playwright-core> node tools/shoot-css-vars.mjs <outDir>
```

`tools/shoot-css-vars.mjs` serves the real `ui/` and the real `design/` assets from the checkout through
`tools/ui-in-edge.mjs`, reaches both states through the real code paths (the microphone button with the voice-pack
download stubbed; the conversation log with a saved `web_search` result), and prints the computed padding and font
of each spot. There is no app process, no build, no user profile, no model and no backend, so nothing it does can
read or write an installed Plinth. `before/` is `origin/main` at `dabd7357`, `after/` is the commit that fixes it.