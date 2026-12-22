# Editor support

Two things make an editor understand Tarn: the language server that is part of `tarn`,
and a tree-sitter grammar for colours.

## The language server

    tarn lsp

speaks the Language Server Protocol on standard input and output. Any editor with an LSP
client can use it: tell it to run that command for files ending in `.tarn`. It reports
errors as you type, shows on hover what a name is, jumps to definitions (also into the
standard library), formats, and lists the outline of a file. What exactly it answers is
in docs/SPEC.md, section 15.4.

## The grammar

`tree-sitter-tarn/` is a tree-sitter grammar with queries for highlighting
(`queries/highlights.scm`), scopes (`locals.scm`) and indentation (`indents.scm`). The
capture names are the ones Neovim uses. The generated parser is in `src/`; building it
takes a C compiler and nothing else:

    cc -shared -fPIC -O2 -I tree-sitter-tarn/src \
      tree-sitter-tarn/src/parser.c tree-sitter-tarn/src/scanner.c -o tarn.so

To change the grammar, edit `grammar.js` or `src/scanner.c`, then run `tree-sitter
generate` and `tree-sitter test` in `tree-sitter-tarn/` (tree-sitter CLI 0.25 or later).
`cargo test --test editors` then compares the grammar with the compiler's own parser on
every Tarn file in the repository.

## Neovim (0.11 or later)

This setup is tested by `cargo test --test editors`.

1. Copy `nvim/tarn.lua` to `~/.config/nvim/plugin/`.
2. Build the parser as above and put it at `~/.local/share/nvim/site/parser/tarn.so`.
3. Copy `tree-sitter-tarn/queries/*.scm` to `~/.config/nvim/queries/tarn/`.

`tarn` has to be on the `PATH`, or set `vim.g.tarn_command` to where it is. Without
steps 2 and 3 there are no colours, but the language server works.

## Other editors

Not tested here. What they need is the same two things:

- an LSP client set to run `tarn lsp` for `.tarn` files, with the language id `tarn`;
- for editors that use tree-sitter (Helix, Zed, Emacs 29 and later), the grammar in
  `tree-sitter-tarn/`. Their highlight queries use other capture names than Neovim's in
  places, so `queries/highlights.scm` may need its names adapted.
