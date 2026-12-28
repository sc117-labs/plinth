# Libraries the chat page ships

Pinned files from the npm packages below, loaded from the app itself (no CDN, no install step). `tools/test-chat-markdown.mjs`
checks every file here against the SHA-256 in the table, so an edited or swapped file fails the UI tests.
`.gitattributes` keeps git from changing their line ends.

| File | Package and file in it | Bytes | SHA-256 of the published file |
|---|---|---|---|
| `markdown-it/markdown-it.esm.min.mjs` | markdown-it 15.2.2, `dist/browser/markdown-it.esm.min.mjs` | 129833 | `b3f1c42a8d418fd92e2007021f87e6e38b40a235eb377636f93d30627ce5723e` |
| `highlight/highlight.min.mjs` | @highlightjs/cdn-assets 11.13.0, `es/highlight.min.js` | 137488 | `a1806228df2f7af236ad7ef99afddcbd020a496103a62022edf16dc92308d995` |
| `highlight/powershell.min.mjs` | @highlightjs/cdn-assets 11.13.0, `es/languages/powershell.min.js` | 4649 | `fc5df36bd08c53167a98e00a8282d802312eac2f2094751952a04107514693a8` |
| `highlight/dockerfile.min.mjs` | @highlightjs/cdn-assets 11.13.0, `es/languages/dockerfile.min.js` | 510 | `bfd0d29164d807ab901fe65ea1d6ea951f8b92af7d525bc8671a6cf60730bd2a` |
| `highlight/dos.min.mjs` | @highlightjs/cdn-assets 11.13.0, `es/languages/dos.min.js` | 1432 | `329f34e1b87d461f7585a3d75eaccce995fdd7f68fefcee701f7720d55158fb4` |
| `temml/temml.min.mjs` | temml 0.14.1, `dist/temml.min.js` | 169123 | `1e43ebf42cc38da23ce77bc31fad7bce034998af75ca5123ecf60eeeaa0189af` |
| `temml/Temml-Local.css` | temml 0.14.1, `dist/Temml-Local.css` | 8992 | `544f4e3fee4c36f4568e4f145fa626dc9573c5f4c96c523aadcc433c3989a239` |

Two differences from the packages:

- The highlight.js files are renamed from `.js` to `.mjs`. They are ES modules, and Node only reads them as such under that name.
- `temml.min.mjs` has one line added at its end, `export default temml;`: the package publishes its minified build as a classic
  script. The hash above is of the file without that line. The font `Temml.woff2` that the CSS names is not shipped;
  `css/chat-markdown.css` uses the system's math font instead.

| Package | License | Source | npm integrity |
|---|---|---|---|
| markdown-it 15.2.2 | MIT (`markdown-it/LICENSE`); what it bundles: `markdown-it/LICENSE-bundled.txt` | <https://github.com/markdown-it/markdown-it> | sha512-pGN/uzpFJntXypDJ9SCeQaeDqppePXLyoXEjLWG1d0M5HEkMWCXyAG41SDoWZN80alIzb7HnbURo4ixRWiV32A== |
| @highlightjs/cdn-assets 11.13.0 | BSD-3-Clause (`highlight/LICENSE`) | <https://github.com/highlightjs/highlight.js> | sha512-MLjGCvvXhQmBPuCFA0UWl7FGwL8mAsHASG6XJ2PdEq2ZGy/bVwEZRejnUIWzvfbtxUFR0ULNYU0jaw6pHjYJPg== |
| temml 0.14.1 | MIT (`temml/LICENSE`) | <https://github.com/ronkok/Temml> | sha512-g4mi74qfAvLPLxI6QRnIIxOVhy3q7cZPMrXFWyh0JOVM47yYWpz5zd7n+Sk+aPDEue/t9rvSnxSW7KKvYPJHRg== |

To update one: `npm pack <package>@<version>` in an empty folder, copy the file named above, and change its row here. The same
libraries are named in `licenses/THIRD-PARTY-NOTICES.txt` (written by `tools/gen-notices.mjs`).
