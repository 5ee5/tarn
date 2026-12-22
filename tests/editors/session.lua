-- Run by tests/editors.rs inside Neovim, with editors/nvim/tarn.lua
-- installed as a plugin. Opens a Tarn file the way a person would and
-- writes down what the editor then knows about it.

local out = assert(io.open(vim.env.TARN_REPORT, "w"))
local function say(text)
  out:write(text .. "\n")
end

vim.cmd.edit(vim.env.TARN_FILE)
say("filetype: " .. vim.bo.filetype)
say("commentstring: " .. vim.bo.commentstring)

-- Colours: the capture that wins at a few places.
local function capture(line, column)
  local found = vim.treesitter.get_captures_at_pos(0, line, column)
  local last = found[#found]
  return last and last.capture or "none"
end
say("highlighter: " .. tostring(vim.treesitter.highlighter.active[vim.api.nvim_get_current_buf()] ~= nil))
vim.treesitter.get_parser(0, "tarn"):parse()
for _, place in ipairs({
  { 0, 3, "comment" },
  { 1, 0, "fn" },
  { 1, 3, "double" },
  { 1, 10, "n" },
  { 1, 13, "Int" },
  { 1, 32, "2" },
  { 3, 8, "w" },
  { 4, 2, "let" },
  { 4, 15, "call" },
  { 5, 8, "print" },
  { 5, 15, "string" },
  { 5, 21, "interpolation brace" },
  { 5, 22, "interpolated name" },
}) do
  say("colour of " .. place[3] .. ": " .. capture(place[1], place[2]))
end

-- The language server.
local attached = vim.wait(10000, function()
  return #vim.lsp.get_clients({ bufnr = 0, name = "tarn" }) > 0
end, 20)
say("server attached: " .. tostring(attached))
local arrived = vim.wait(10000, function()
  return #vim.diagnostic.get(0) > 0
end, 20)
say("diagnostics arrived: " .. tostring(arrived))
for _, d in ipairs(vim.diagnostic.get(0)) do
  say(string.format("diagnostic %d:%d-%d:%d %s", d.lnum, d.col, d.end_lnum, d.end_col, (d.message:gsub("\n", " | "))))
end
local client = vim.lsp.get_clients({ bufnr = 0, name = "tarn" })[1]
local function ask(method, line, column)
  local params = {
    textDocument = { uri = vim.uri_from_bufnr(0) },
    position = { line = line, character = column },
  }
  local answer = client:request_sync(method, params, 10000, 0)
  return answer and answer.result
end
local hover = ask("textDocument/hover", 4, 16)
say("hover: " .. (hover and hover.contents.value:gsub("\n", " | ") or "nothing"))
local place = ask("textDocument/definition", 4, 16)
say("definition: " .. (place and (vim.fs.basename(vim.uri_to_fname(place.uri)) .. " " .. place.range.start.line .. ":" .. place.range.start.character) or "nothing"))

-- Repair the mistake and format; the complaint goes away.
vim.api.nvim_buf_set_lines(0, 5, 6, false, { '      w.out.print(  "it is {answer}" )' })
local cleared = vim.wait(10000, function()
  return #vim.diagnostic.get(0) == 0
end, 20)
say("diagnostics cleared: " .. tostring(cleared))
vim.lsp.buf.format({ timeout_ms = 10000 })
say("line 6 after formatting: " .. vim.api.nvim_buf_get_lines(0, 5, 6, false)[1])
out:close()
vim.cmd("qa!")
