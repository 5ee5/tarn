; Indentation for editors that take it from the syntax tree (Neovim's
; nvim-treesitter). Tarn is indented by two spaces; `tarn fmt` is the judge.

[
  (block)
  (struct_declaration)
  (enum_declaration)
  (match_expression)
  (arguments)
  (parameters)
  (list)
  (map)
  (tuple)
] @indent.begin

[
  "}"
  ")"
  "]"
] @indent.branch @indent.end

(raw_string) @indent.ignore
(comment) @indent.auto
