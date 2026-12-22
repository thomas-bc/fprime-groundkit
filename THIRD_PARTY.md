# Third-party files

JavaScript libraries kept in this repository and served by the binary. Each is kept once. There is no package
manager for the page: an update replaces the files below with those of the new release.

| Library | Version | Licence | Files | Used by | Origin |
|---|---|---|---|---|---|
| Lit | 3.2.1 (`lit-html` 3.2.1, `lit-element` 4.1.1, `@lit/reactive-element` 2.0.4) | BSD-3-Clause, `crates/groundkit-shell/ui/lit.LICENSE.md` | `crates/groundkit-shell/ui/lit.js` | every tab, as `/ui/lit.js` | `core/lit-core.min.js` of <https://github.com/lit/dist> at the tag `v3.2.1` (the npm package `lit` does not hold the bundle) |
| CodeMirror 5 | 5.65.21 | MIT, `plugins/sequences/ui/codemirror/LICENSE.md` | `plugins/sequences/ui/codemirror/`: `codemirror.js`, `codemirror.css`, `lint.js`, `show-hint.js`, `show-hint.css` | the editor of the Sequences tab | `lib/codemirror.js`, `lib/codemirror.css`, `addon/lint/lint.js`, `addon/hint/show-hint.js`, `addon/hint/show-hint.css` of the npm package `codemirror@5.65.21` (<https://cdn.jsdelivr.net/npm/codemirror@5.65.21/>) |
| Chart.js | 4.4.1 | MIT, `plugins/charts/ui/chart.LICENSE.md` | `plugins/charts/ui/chart.umd.js` | the Charts tab and the `chart` widget of the Dashboard | `dist/chart.umd.js` of the npm package `chart.js@4.4.1` (<https://cdn.jsdelivr.net/npm/chart.js@4.4.1/dist/chart.umd.js>) |

The files are those of upstream, byte for byte, with one edit: the last line of `lit.js` and of `chart.umd.js`
(`//# sourceMappingURL=...`) is removed, because the binary serves no source map. `THIRD_PARTY.sha256` holds the
SHA-256 of each file as kept here, and `scripts/check.sh fast` compares (`sha256sum -c THIRD_PARTY.sha256`): a
change of one of these files that is not an update of the library fails the checks.

To update a library: replace its files with the same files of the new release (less the source map line), its
licence file if that changed, the version in this table and the lines of `THIRD_PARTY.sha256`
(`sha256sum <file>`), then run `scripts/check.sh fast ref`. The version of each file is in the file itself:
`CodeMirror.version` in `codemirror.js`, the first comment of `chart.umd.js`, and `litHtmlVersions` in `lit.js`.
Nothing proposes these updates: the versions are compared with upstream at each release.

## Compiled into the binary

SQLite, as the C source that the crate `libsqlite3-sys` carries (`rusqlite` with the feature `bundled`); its
version is that of the crate in `Cargo.lock`. SQLite is in the public domain and asks for no notice.

The Rust crates are those of `Cargo.lock`; `cargo deny check` refuses a licence that `deny.toml` does not allow.
Most of these licences ask that their text go with a binary. [THIRD_PARTY_RUST.txt](THIRD_PARTY_RUST.txt) holds
them, for the crates compiled into the binaries (`about.toml`: no crate that only a test or a build script
uses). A binary handed to anyone is handed with that file and with the three licence files of the table above.

The file is written by `cargo-about` 0.9.3 ([CONTRIBUTING.md](CONTRIBUTING.md#checks)), and
`scripts/check.sh fast` fails when it is not what this command writes: run it after a change of `Cargo.lock`.

```
cargo about generate --locked about.hbs -o THIRD_PARTY_RUST.txt
```
