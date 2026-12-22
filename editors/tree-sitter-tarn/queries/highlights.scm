; Highlighting for Tarn. Later patterns win over earlier ones in Neovim;
; the order goes from the general to the particular.

(identifier) @variable

((identifier) @variable.builtin
  (#eq? @variable.builtin "self"))

(type_identifier) @type

((type_identifier) @type.builtin
  (#any-of? @type.builtin "Int" "Float" "Bool" "Str" "List" "Map" "Set" "Option" "Result" "Never"))

; Declarations

(function_declaration
  name: (identifier) @function)

(function_declaration
  owner: (type_identifier) @type
  name: (identifier) @function.method)

(parameter
  name: (identifier) @variable.parameter)

(field_declaration
  name: (identifier) @property)

(variant
  name: (type_identifier) @constructor)

(variant_field
  name: (identifier) @property)

(constant_declaration
  name: (identifier) @constant)

(use_declaration
  path: (identifier) @module)

(named_type
  module: (identifier) @module)

(constructor_pattern
  module: (identifier) @module)

; Uses

(call_expression
  function: (identifier) @function.call)

(call_expression
  function: (field_expression
    field: (identifier) @function.method.call))

(call_expression
  function: (type_identifier) @constructor)

(call_expression
  function: (field_expression
    field: (type_identifier) @constructor))

(field_expression
  field: (identifier) @property)

(field_expression
  field: (integer) @property)

(call_expression
  function: (field_expression
    field: (identifier) @function.method.call))

(named_argument
  name: (identifier) @variable.parameter)

(constructor_pattern
  name: (type_identifier) @constructor)

((type_identifier) @constructor
  (#any-of? @constructor "Some" "None" "Ok" "Err"))

; Literals

(integer) @number
(float) @number.float
(char) @character
(boolean) @boolean
(string) @string
(raw_string) @string
(escape_sequence) @string.escape

(test_declaration
  name: (string) @string.special)

(comment) @comment @spell

(wildcard) @character.special

; Keywords

[
  "use"
  "pub"
  "let"
  "var"
  "struct"
  "enum"
  "test"
  "assert"
] @keyword

"fn" @keyword.function

[
  "if"
  "else"
  "match"
] @keyword.conditional

[
  "for"
  "in"
  "while"
] @keyword.repeat

(break_statement) @keyword.repeat
(continue_statement) @keyword.repeat

"return" @keyword.return

[
  "and"
  "or"
  "not"
] @keyword.operator

; Operators and punctuation

[
  "+"
  "-"
  "*"
  "/"
  "%"
  "=="
  "!="
  "<"
  "<="
  ">"
  ">="
  "&"
  "|"
  "^"
  "~"
  "<<"
  ">>"
  "="
  "+="
  "-="
  "*="
  "/="
  "%="
  "=>"
  "->"
  ".."
  "..="
  "?"
] @operator

[
  "("
  ")"
  "["
  "]"
  "{"
  "}"
] @punctuation.bracket

[
  ","
  "."
  ":"
] @punctuation.delimiter

; The braces of an interpolation are not ordinary brackets.
(interpolation
  "{" @punctuation.special
  "}" @punctuation.special)
