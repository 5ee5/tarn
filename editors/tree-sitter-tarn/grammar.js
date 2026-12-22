/**
 * Tree-sitter grammar for Tarn. It follows docs/SPEC.md, section 2, and is
 * a little more forgiving than the compiler: it is for colouring and moving
 * around in code, not for judging it.
 *
 * Newlines end statements in Tarn, except where the line clearly goes on
 * (SPEC 1.6). That rule lives in src/scanner.c, which hands out a
 * `_newline` token only where a newline counts.
 */

/// <reference types="tree-sitter-cli/dsl" />
// @ts-check

const PREC = {
  lambda: 0,
  or: 1,
  and: 2,
  not: 3,
  compare: 4,
  bit_or: 5,
  bit_xor: 6,
  bit_and: 7,
  shift: 8,
  sum: 9,
  product: 10,
  unary: 11,
  postfix: 12,
  type_arguments: 13,
};

/** One or more `rule`, separated by commas, with an optional last comma. */
const commaSep1 = (rule) => seq(rule, repeat(seq(',', rule)), optional(','));
const commaSep = (rule) => optional(commaSep1(rule));

/** Any number of `rule`, separated by one or more `sep`. */
const separated = (rule, sep) =>
  seq(repeat(sep), optional(seq(rule, repeat(seq(repeat1(sep), rule)), repeat(sep))));

module.exports = grammar({
  name: 'tarn',

  externals: ($) => [$._newline, $._error_sentinel],

  extras: ($) => [/[ \t\r\n]/, $.comment],

  word: ($) => $.identifier,

  rules: {
    source_file: ($) => repeat(choice($._item, $._newline)),

    _item: ($) =>
      choice(
        $.use_declaration,
        $.function_declaration,
        $.struct_declaration,
        $.enum_declaration,
        $.constant_declaration,
        $.test_declaration,
      ),

    // ---- Declarations ----

    use_declaration: ($) =>
      seq(
        'use',
        field('path', $.identifier),
        repeat(seq('.', field('path', $.identifier))),
        optional(
          seq('.', '{', commaSep1(field('name', choice($.identifier, $.type_identifier))), '}'),
        ),
      ),

    function_declaration: ($) =>
      seq(
        optional('pub'),
        'fn',
        optional(
          seq(field('owner', $.type_identifier), optional($.type_parameters), '.'),
        ),
        field('name', $.identifier),
        optional($.type_parameters),
        field('parameters', $.parameters),
        optional(seq('->', field('return_type', $._type))),
        // Only the standard library declares functions without a body.
        optional(field('body', $._body)),
      ),

    _body: ($) => choice($.block, seq('=>', $._expression)),

    type_parameters: ($) => seq('[', commaSep1($.type_identifier), ']'),

    parameters: ($) => seq('(', commaSep($.parameter), ')'),

    parameter: ($) =>
      seq(field('name', $.identifier), optional(seq(':', field('type', $._type)))),

    struct_declaration: ($) =>
      seq(
        optional('pub'),
        'struct',
        field('name', $.type_identifier),
        optional($.type_parameters),
        '{',
        separated($.field_declaration, choice($._newline, ',')),
        '}',
      ),

    field_declaration: ($) =>
      seq(
        optional('pub'),
        optional('var'),
        field('name', $.identifier),
        ':',
        field('type', $._type),
      ),

    enum_declaration: ($) =>
      seq(
        optional('pub'),
        'enum',
        field('name', $.type_identifier),
        optional($.type_parameters),
        '{',
        separated($.variant, choice($._newline, ',')),
        '}',
      ),

    variant: ($) =>
      seq(
        field('name', $.type_identifier),
        optional(seq('(', commaSep1($.variant_field), ')')),
      ),

    variant_field: ($) =>
      seq(optional(seq(field('name', $.identifier), ':')), field('type', $._type)),

    constant_declaration: ($) =>
      seq(
        optional('pub'),
        'let',
        field('name', $.identifier),
        optional(seq(':', field('type', $._type))),
        '=',
        field('value', $._expression),
      ),

    test_declaration: ($) => seq('test', field('name', $.string), field('body', $.block)),

    // ---- Types ----

    _type: ($) =>
      choice(
        $.optional_type,
        $.named_type,
        $.tuple_type,
        $.function_type,
        $.parenthesized_type,
      ),

    optional_type: ($) => prec(1, seq($._type, '?')),

    named_type: ($) =>
      seq(
        repeat(seq(field('module', $.identifier), '.')),
        field('name', $.type_identifier),
        optional($.type_arguments),
      ),

    type_arguments: ($) => seq('[', commaSep1($._type), ']'),

    parenthesized_type: ($) => seq('(', $._type, ')'),

    tuple_type: ($) =>
      seq(
        '(',
        optional(seq($._type, ',', $._type, repeat(seq(',', $._type)), optional(','))),
        ')',
      ),

    // `fn() -> Int?` returns an `Int?`: the `?` belongs to the result.
    function_type: ($) =>
      prec.right(
        0,
        seq('fn', '(', commaSep($._type), ')', optional(seq('->', field('return_type', $._type)))),
      ),

    // ---- Statements ----

    block: ($) => seq('{', separated($._statement, $._newline), '}'),

    _statement: ($) =>
      choice(
        $.let_statement,
        $.var_statement,
        $.assignment,
        $.while_statement,
        $.for_statement,
        $.break_statement,
        $.continue_statement,
        $.return_statement,
        $.assert_statement,
        $._expression,
      ),

    let_statement: ($) =>
      seq(
        'let',
        field('pattern', $._pattern),
        optional(seq(':', field('type', $._type))),
        '=',
        field('value', $._expression),
        optional(seq('else', field('otherwise', $.block))),
      ),

    var_statement: ($) =>
      seq(
        'var',
        field('name', $.identifier),
        optional(seq(':', field('type', $._type))),
        '=',
        field('value', $._expression),
      ),

    assignment: ($) =>
      seq(
        field('left', $._expression),
        field('operator', choice('=', '+=', '-=', '*=', '/=', '%=')),
        field('right', $._expression),
      ),

    while_statement: ($) =>
      seq('while', field('condition', $._condition), field('body', $.block)),

    for_statement: ($) =>
      seq(
        'for',
        field('pattern', $._pattern),
        'in',
        field('value', $._expression),
        optional(seq(field('operator', choice('..', '..=')), field('end', $._expression))),
        field('body', $.block),
      ),

    break_statement: (_) => 'break',

    continue_statement: (_) => 'continue',

    return_statement: ($) => prec.right(seq('return', optional($._expression))),

    assert_statement: ($) =>
      seq(
        'assert',
        field('condition', $._expression),
        optional(seq(',', field('message', $._expression))),
      ),

    _condition: ($) => choice($._expression, $.let_condition),

    let_condition: ($) =>
      seq('let', field('pattern', $._pattern), '=', field('value', $._expression)),

    // ---- Expressions ----

    _expression: ($) =>
      choice(
        $.binary_expression,
        $.unary_expression,
        $.call_expression,
        $.field_expression,
        $.index_expression,
        $.try_expression,
        $.integer,
        $.float,
        $.char,
        $.string,
        $.raw_string,
        $.boolean,
        $.identifier,
        $.type_identifier,
        $.generic_type,
        $.unit,
        $.parenthesized_expression,
        $.tuple,
        $.list,
        $.map,
        $.if_expression,
        $.match_expression,
        $.lambda,
      ),

    binary_expression: ($) => {
      const table = [
        ['or', PREC.or],
        ['and', PREC.and],
        ['==', PREC.compare],
        ['!=', PREC.compare],
        ['<', PREC.compare],
        ['<=', PREC.compare],
        ['>', PREC.compare],
        ['>=', PREC.compare],
        ['|', PREC.bit_or],
        ['^', PREC.bit_xor],
        ['&', PREC.bit_and],
        ['<<', PREC.shift],
        ['>>', PREC.shift],
        ['+', PREC.sum],
        ['-', PREC.sum],
        ['*', PREC.product],
        ['/', PREC.product],
        ['%', PREC.product],
      ];
      return choice(
        ...table.map(([operator, precedence]) =>
          prec.left(
            precedence,
            seq(
              field('left', $._expression),
              // @ts-ignore
              field('operator', operator),
              field('right', $._expression),
            ),
          ),
        ),
      );
    },

    unary_expression: ($) =>
      choice(
        prec(PREC.not, seq(field('operator', 'not'), field('operand', $._expression))),
        prec(
          PREC.unary,
          seq(field('operator', choice('-', '~')), field('operand', $._expression)),
        ),
      ),

    call_expression: ($) =>
      prec(
        PREC.postfix,
        seq(field('function', $._expression), field('arguments', $.arguments)),
      ),

    arguments: ($) => seq('(', commaSep(choice($.named_argument, $._expression)), ')'),

    named_argument: ($) =>
      seq(field('name', $.identifier), ':', field('value', $._expression)),

    field_expression: ($) =>
      prec(
        PREC.postfix,
        seq(
          field('value', $._expression),
          '.',
          field('field', choice($.identifier, $.type_identifier, $.integer)),
        ),
      ),

    index_expression: ($) =>
      prec(
        PREC.postfix,
        seq(field('value', $._expression), '[', field('index', $._expression), ']'),
      ),

    try_expression: ($) => prec(PREC.postfix, seq($._expression, '?')),

    // `Stack[Int]`: after a type name, `[` opens type arguments.
    generic_type: ($) =>
      prec(PREC.type_arguments, seq(field('name', $.type_identifier), $.type_arguments)),

    unit: (_) => seq('(', ')'),

    parenthesized_expression: ($) => seq('(', $._expression, ')'),

    tuple: ($) =>
      seq(
        '(',
        $._expression,
        ',',
        $._expression,
        repeat(seq(',', $._expression)),
        optional(','),
        ')',
      ),

    list: ($) => seq('[', commaSep($._expression), ']'),

    map: ($) => choice(seq('[', ':', ']'), seq('[', commaSep1($.map_entry), ']')),

    map_entry: ($) => seq(field('key', $._expression), ':', field('value', $._expression)),

    if_expression: ($) =>
      prec.right(
        seq(
          'if',
          field('condition', $._condition),
          field('consequence', $.block),
          optional(seq('else', field('alternative', choice($.if_expression, $.block)))),
        ),
      ),

    match_expression: ($) =>
      seq(
        'match',
        field('value', $._expression),
        '{',
        separated($.match_arm, choice($._newline, ',')),
        '}',
      ),

    match_arm: ($) =>
      seq(
        field('pattern', $._pattern),
        optional(seq('if', field('guard', $._expression))),
        '=>',
        field('value', choice($._expression, $.block)),
      ),

    lambda: ($) =>
      prec.right(
        PREC.lambda,
        seq(
          'fn',
          field('parameters', $.parameters),
          optional(seq('->', field('return_type', $._type))),
          field('body', $._body),
        ),
      ),

    // ---- Patterns ----

    _pattern: ($) =>
      choice(
        $.or_pattern,
        $.wildcard,
        $.identifier,
        $.integer,
        $.negative_pattern,
        $.char,
        $.string,
        $.boolean,
        $.constructor_pattern,
        $.tuple_pattern,
      ),

    or_pattern: ($) => prec.left(seq($._pattern, '|', $._pattern)),

    wildcard: (_) => '_',

    negative_pattern: ($) => seq('-', $.integer),

    constructor_pattern: ($) =>
      seq(
        repeat(seq(field('module', $.identifier), '.')),
        optional(seq(field('type', $.type_identifier), '.')),
        field('name', $.type_identifier),
        optional(seq('(', commaSep1($._pattern), ')')),
      ),

    tuple_pattern: ($) =>
      seq('(', $._pattern, ',', $._pattern, repeat(seq(',', $._pattern)), optional(','), ')'),

    // ---- Tokens ----

    identifier: (_) => /[a-z_][a-zA-Z0-9_]*/,

    type_identifier: (_) => /[A-Z][a-zA-Z0-9_]*/,

    integer: (_) => token(choice(/0x[0-9a-fA-F_]+/, /0b[01_]+/, /[0-9][0-9_]*/)),

    float: (_) =>
      token(
        choice(
          /[0-9][0-9_]*\.[0-9][0-9_]*([eE][+-]?[0-9][0-9_]*)?/,
          /[0-9][0-9_]*[eE][+-]?[0-9][0-9_]*/,
        ),
      ),

    boolean: (_) => choice('true', 'false'),

    char: (_) => token(seq("'", choice(/[^'\\\n]/, /\\[^\n][^'\n]*/), "'")),

    string: ($) =>
      seq(
        '"',
        repeat(choice($.string_content, $.escape_sequence, $.interpolation)),
        token.immediate('"'),
      ),

    // A `}` that closes nothing is ordinary text. The precedence keeps
    // `//` inside a string from starting a comment.
    string_content: (_) => token.immediate(prec(1, /[^"\\{\n]+/)),

    escape_sequence: (_) =>
      token.immediate(
        prec(1, seq('\\', choice(/x[0-9a-fA-F]{2}/, /u\{[0-9a-fA-F]{1,6}\}/, /[^\n]/))),
      ),

    interpolation: ($) => seq(token.immediate('{'), $._expression, '}'),

    raw_string: (_) => /`[^`]*`/,

    comment: (_) => token(seq('//', /[^\n]*/)),
  },
});
