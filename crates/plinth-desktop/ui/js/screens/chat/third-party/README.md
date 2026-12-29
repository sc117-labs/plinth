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
| `pdfjs/pdf.min.mjs` | pdfjs-dist 6.5.438, `legacy/build/pdf.min.mjs` | 537769 | `522ad2c83bc8a0010e7f0cc60d0892b77c8d2bf2c9702dc12288311d94270f42` |
| `pdfjs/pdf.worker.min.mjs` | pdfjs-dist 6.5.438, `legacy/build/pdf.worker.min.mjs` | 1327591 | `b4c8353ded0d88d2e2009574a29eb4e0c3ff7e942ecdf51ef5f71566a9667f31` |
| `pdfjs/decoders/jbig2_nowasm_fallback.js` | pdfjs-dist 6.5.438, `wasm/jbig2_nowasm_fallback.js` | 132439 | `70150223396487e1ccfef7eac61fc780074ad7fcc9e843b702a8a3bc23107494` |
| `pdfjs/decoders/openjpeg_nowasm_fallback.js` | pdfjs-dist 6.5.438, `wasm/openjpeg_nowasm_fallback.js` | 338458 | `2855f1590e7fd7abbbf204cd13a5c09d30c92fe2c9313fb72b64aa763fe8b4f3` |
| `pdfjs/cmaps/*.bcmap` | pdfjs-dist 6.5.438, `cmaps/`, 168 files | 1165667 | `23e8773cd40806cda110ca65ea38c7634a48038b701118a7827a2b1aeefa760a` |
| `pdfjs/fonts/*.pfb` | pdfjs-dist 6.5.438, `standard_fonts/`, 10 files | 200615 | `45e4810ad7be294edced1cf7ad032ae171962dc8cf5719d6ca0345471365faf7` |
| `mermaid/mermaid.min.js` | mermaid 13.0.0, `dist/mermaid.min.js` | 2661855 | `bf855332d909c8a5ec994c173e012110dea009ff1fc5d562cd736a76d4971bc5` |

The hash of a folder is that of a text with one line for each file, in order of the names: the name, a space, its SHA-256.

Two differences from the packages:

- The highlight.js files are renamed from `.js` to `.mjs`. They are ES modules, and Node only reads them as such under that name.
- `temml.min.mjs` has one line added at its end, `export default temml;`: the package publishes its minified build as a classic
  script. The hash above is of the file without that line. The font `Temml.woff2` that the CSS names is not shipped;
  `css/chat-markdown.css` uses the system's math font instead.

Mermaid draws `mermaid` code blocks (`../preview.js`). Its single classic-script file is loaded on demand with a dynamic import;
the bundle runs in the page (allowed by `script-src 'self'`) and is called with `securityLevel: 'strict'`. Its output is
shown as a `data:image/svg+xml` picture, like an `svg` code block, so no script of the diagram runs. The package's
`LICENSE` and `THIRD_PARTY_NOTICES` (the notices bundled into `mermaid.min.js`, including d3-sankey and other third-party
parts) are shipped beside it.

pdf.js reads PDF files (`../pdf.js`). What is not taken from its package, and why:

- the `legacy` build is used, for the WebKitGTK of an older Linux knows less than the newest browsers;
- no `.wasm`: the content security policy of the app does not allow WebAssembly. The package has the two decoders for pictures
  (JBIG2 and fax, JPEG 2000) as plain JavaScript too;
- no Liberation fonts: they are under the GPL. A PDF that names Helvetica or Arial without having it is drawn with a font of the
  system. Only a page as a picture is concerned, not its text;
- no scripting, no viewer, no renderer for a worker.

| Package | License | Source | npm integrity |
|---|---|---|---|
| markdown-it 15.2.2 | MIT (`markdown-it/LICENSE`); what it bundles: `markdown-it/LICENSE-bundled.txt` | <https://github.com/markdown-it/markdown-it> | sha512-pGN/uzpFJntXypDJ9SCeQaeDqppePXLyoXEjLWG1d0M5HEkMWCXyAG41SDoWZN80alIzb7HnbURo4ixRWiV32A== |
| @highlightjs/cdn-assets 11.13.0 | BSD-3-Clause (`highlight/LICENSE`) | <https://github.com/highlightjs/highlight.js> | sha512-MLjGCvvXhQmBPuCFA0UWl7FGwL8mAsHASG6XJ2PdEq2ZGy/bVwEZRejnUIWzvfbtxUFR0ULNYU0jaw6pHjYJPg== |
| temml 0.14.1 | MIT (`temml/LICENSE`) | <https://github.com/ronkok/Temml> | sha512-g4mi74qfAvLPLxI6QRnIIxOVhy3q7cZPMrXFWyh0JOVM47yYWpz5zd7n+Sk+aPDEue/t9rvSnxSW7KKvYPJHRg== |
| pdfjs-dist 6.5.438 | Apache-2.0 (`pdfjs/LICENSE`); decoders: BSD-3-Clause, BSD-2-Clause and Apache-2.0 (`pdfjs/decoders/LICENSE*`); character maps: BSD-3-Clause, Adobe (`pdfjs/cmaps/LICENSE`); fonts: BSD-3-Clause, PDFium (`pdfjs/fonts/LICENSE_FOXIT`) | <https://github.com/mozilla/pdf.js> | sha512-vg8Pw1x+AFKy4AMDvhuWl5cOYV8d698UoEANoFFhc79hqXDnZQqnOXoxw3HG907WHOg1JYOvLhP756boddFxpA== |
| mermaid 13.0.0 | MIT (`mermaid/LICENSE`); bundled third-party notices: `mermaid/THIRD_PARTY_NOTICES` (d3-sankey BSD-3-Clause and others) | <https://github.com/mermaid-js/mermaid> | sha512-0Uk8PJOpT+swi1Pl+tuja0rpeBFNpC8KXNQwFqyBvggxR3ywmM6fA4JJDSJCTjFvPHSjlly7dsuedjHZR4GGIQ== |

To update one: `npm pack <package>@<version>` in an empty folder, copy the file named above, and change its row here. The same
libraries are named in `licenses/THIRD-PARTY-NOTICES.txt` (written by `tools/gen-notices.mjs`).
