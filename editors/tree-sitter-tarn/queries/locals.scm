; Scopes and the names declared in them.

[
  (source_file)
  (function_declaration)
  (lambda)
  (block)
  (match_arm)
  (for_statement)
  (test_declaration)
] @local.scope

(parameter
  name: (identifier) @local.definition.parameter)

(var_statement
  name: (identifier) @local.definition.var)

(let_statement
  pattern: (identifier) @local.definition.var)

(for_statement
  pattern: (identifier) @local.definition.var)

(function_declaration
  name: (identifier) @local.definition.function)

(constant_declaration
  name: (identifier) @local.definition.constant)

(identifier) @local.reference
