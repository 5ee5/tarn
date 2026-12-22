-- Run by tests/editors.rs inside Neovim. Parses every file named in the
-- list with the Tarn grammar and writes, for each, whether the tree has
-- errors and how many nodes of each kind it has.

local list, report = vim.env.TARN_FILES, vim.env.TARN_REPORT
local out = assert(io.open(report, "w"))

-- The queries must compile against the grammar, as they would in use.
for _, name in ipairs({ "highlights", "locals", "indents" }) do
  local ok, err = pcall(vim.treesitter.query.get, "tarn", name)
  if not ok or err == nil then
    out:write("query " .. name .. " failed: " .. tostring(err) .. "\n")
  end
end

local function count(node, counts)
  local kind = node:type()
  counts[kind] = (counts[kind] or 0) + 1
  if kind == "block" then
    for child in node:iter_children() do
      if child:named() and child:type() ~= "comment" then
        counts.statements = (counts.statements or 0) + 1
      end
    end
  end
  for child in node:iter_children() do
    if child:named() then
      count(child, counts)
    end
  end
end

for path in io.lines(list) do
  local file = assert(io.open(path, "rb"))
  local source = file:read("*a")
  file:close()
  local root = vim.treesitter.get_string_parser(source, "tarn"):parse()[1]:root()
  local counts = {}
  count(root, counts)
  local parts = {}
  for kind, n in pairs(counts) do
    table.insert(parts, kind .. "=" .. n)
  end
  table.sort(parts)
  out:write(path .. "\t" .. (root:has_error() and "error" or "ok") .. "\t" .. table.concat(parts, " ") .. "\n")
end
out:close()
vim.cmd("qa!")
