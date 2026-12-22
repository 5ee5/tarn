-- Tarn in Neovim (0.11 or later).
--
-- Put this file in ~/.config/nvim/plugin/. It needs `tarn` on the PATH, or
-- its place in `vim.g.tarn_command`. Colours come from the tree-sitter
-- grammar if it is installed (see editors/README.md); without it the
-- language server still works.

vim.filetype.add({ extension = { tarn = "tarn" } })

vim.api.nvim_create_autocmd("FileType", {
  pattern = "tarn",
  callback = function(args)
    local buffer = args.buf
    vim.bo[buffer].commentstring = "// %s"
    vim.bo[buffer].expandtab = true
    vim.bo[buffer].shiftwidth = 2
    vim.bo[buffer].softtabstop = 2

    -- Colours, if the parser is there.
    pcall(vim.treesitter.start, buffer, "tarn")

    -- Errors, hover (K), go to definition (CTRL-]), formatting (gq).
    local name = vim.api.nvim_buf_get_name(buffer)
    vim.lsp.start({
      name = "tarn",
      cmd = { vim.g.tarn_command or "tarn", "lsp" },
      root_dir = vim.fs.root(buffer, { ".git" }) or vim.fs.dirname(name),
    }, { bufnr = buffer })
  end,
})
