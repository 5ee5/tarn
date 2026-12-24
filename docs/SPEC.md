# Tarn language specification

Version 0.1. This document is the source of truth for the language. If the implementation
and this document disagree, one of them has a bug; the fix is recorded in `DECISIONS.md`.

Contents: [1 Lexical structure](#1-lexical-structure) ·
[2 Grammar](#2-grammar) · [3 Modules and names](#3-modules-and-names) ·
[4 Types](#4-types) · [5 Declarations](#5-declarations) · [6 Statements](#6-statements) ·
[7 Expressions](#7-expressions) · [8 Patterns](#8-patterns) ·
[9 Type inference](#9-type-inference) · [10 Universal operations](#10-universal-operations) ·
[11 Memory](#11-memory) · [12 Runtime errors](#12-runtime-errors) ·
[13 Programs and tests](#13-programs-and-tests) · [14 Standard library](#14-standard-library) ·
[15 Toolchain](#15-toolchain) · [16 Limits](#16-limits)

## 1 Lexical structure

Source files are UTF-8 text with the extension `.tarn`. Outside string literals and
comments only ASCII is allowed.

### 1.1 Comments and whitespace

`//` starts a comment that runs to the end of the line. Spaces, tabs and carriage returns
separate tokens and are otherwise ignored. Newlines are significant (1.6).

### 1.2 Names

```
LOWER = ( "a".."z" | "_" ) { letter | digit | "_" }
UPPER = "A".."Z" { letter | digit | "_" }
```

`LOWER` names are values: variables, functions, fields, modules. `UPPER` names are types,
enum variants and type parameters. A single `_` is not a name; it is the wildcard.

### 1.3 Keywords

```
and assert break continue else enum false fn for if in let match not or pub return
struct test true use var while
```

These 23 words cannot be used as names. `self` is not a keyword (5.2).

### 1.4 Literals

- **Integers**: decimal `42`, `1_000_000`; hexadecimal `0xff`; binary `0b1010`. Underscores
  may separate digits. A literal must fit in a 64-bit signed integer. The literal
  `9223372036854775808` is allowed only as the operand of unary minus.
- **Floats**: `3.14`, `1e9`, `2.5e-3`. A float literal has a fraction part, an exponent, or
  both. Digits are required on both sides of the point, so `1.max(2)` is a method call on
  an integer.
- **Characters**: `'a'`, `'\n'`, `'é'`. A character literal is an `Int` literal whose value
  is the Unicode code point. It takes the same escapes as strings.
- **Strings**: `"text"`. A string may not contain a raw newline. Escapes:
  `\n` `\r` `\t` `\0` `\\` `\"` `\'` `\{` `\}`, `\xNN` (one byte, two hex digits) and
  `\u{N}` (a code point, 1–6 hex digits, written as UTF-8).
- **Raw strings**: `` `text` ``. Everything between the two backquotes is the string,
  exactly as written: a backslash is a backslash, a brace is a brace, and line breaks are
  part of the text, so a raw string may run over several lines. It cannot contain a
  backquote. A raw string is a `Str` literal like any other and may be used in a
  constant (5.4); it cannot be a pattern or the description of a test.
- **Booleans**: `true`, `false`.

### 1.5 String interpolation

Inside a string literal, `{` *expression* `}` is replaced by the text of the expression's
value (10.4). The expression may contain nested string literals and braces. Write `\{` for
a literal brace. A `}` outside an interpolation is ordinary text.

```tarn
"{name} has {items.len()} items, first is {items[0]}"
```

### 1.6 Newlines

A newline ends a statement, a struct field, an enum variant or a match arm. A newline is
ignored when any of these holds:

1. The innermost open bracket is `(` or `[`.
2. The token before it cannot end an expression: a binary or unary operator, `=` or a
   compound assignment, `,` `.` `:` `->` `=>` `..` `..=`, an opening bracket, or one of the
   keywords `and or not if else match for in while let var assert fn use pub struct enum test`.
   `return` is not in this list: `return` followed by a newline returns `()` (6.7).
3. The next token is `.` `?` `else` `and` `or` `=>` `->` `..` `..=` or a binary operator
   other than `-`.

Rule 3 lets method chains and long conditions be split before the operator:

```tarn
let total = prices
  .filter(fn(p) => p > 0)
  .fold(0, fn(a, p) => a + p)
```

A line that begins with `-`, `(` or `[` always starts a new statement.

## 2 Grammar

EBNF. `{ x }` is zero or more, `[ x ]` is optional. `NL` is a significant newline;
`sep` is `NL` or `,`. Terminals are quoted.

```
file          = { item }
item          = use | function | struct | enum | constant | test

use           = "use" module_path [ "." "{" import { "," import } [ "," ] "}" ]
module_path   = LOWER { "." LOWER }
import        = LOWER | UPPER

function      = [ "pub" ] "fn" [ UPPER [ type_params ] "." ] LOWER [ type_params ]
                "(" [ param { "," param } [ "," ] ] ")" [ "->" type ] body
body          = block | "=>" expr
type_params   = "[" UPPER { "," UPPER } "]"
param         = LOWER [ ":" type ]

struct        = [ "pub" ] "struct" UPPER [ type_params ] "{" [ field { sep field } [ sep ] ] "}"
field         = [ "pub" ] [ "var" ] LOWER ":" type
enum          = [ "pub" ] "enum" UPPER [ type_params ] "{" [ variant { sep variant } [ sep ] ] "}"
variant       = UPPER [ "(" variant_field { "," variant_field } [ "," ] ")" ]
variant_field = [ LOWER ":" ] type
constant      = [ "pub" ] "let" LOWER [ ":" type ] "=" expr
test          = "test" STRING block

type          = base_type { "?" }
base_type     = named_type | tuple_type | fn_type | "(" type ")"
named_type    = [ module_path "." ] UPPER [ "[" type { "," type } "]" ]
tuple_type    = "(" [ type "," type { "," type } [ "," ] ] ")"
fn_type       = "fn" "(" [ type { "," type } ] ")" [ "->" type ]

block         = "{" { statement NL } [ statement ] "}"
statement     = let | var | assign | while | for | "break" | "continue" | return | assert | expr
let           = "let" pattern [ ":" type ] "=" expr [ "else" block ]
var           = "var" LOWER [ ":" type ] "=" expr
assign        = expr ( "=" | "+=" | "-=" | "*=" | "/=" | "%=" ) expr
while         = "while" condition block
for           = "for" pattern "in" expr [ ( ".." | "..=" ) expr ] block
return        = "return" [ expr ]
assert        = "assert" expr [ "," expr ]
condition     = expr | "let" pattern "=" expr

expr          = or_expr
or_expr       = and_expr { "or" and_expr }
and_expr      = not_expr { "and" not_expr }
not_expr      = "not" not_expr | compare
compare       = bit_or [ ( "==" | "!=" | "<" | "<=" | ">" | ">=" ) bit_or ]
bit_or        = bit_xor { "|" bit_xor }
bit_xor       = bit_and { "^" bit_and }
bit_and       = shift { "&" shift }
shift         = sum { ( "<<" | ">>" ) sum }
sum           = product { ( "+" | "-" ) product }
product       = unary { ( "*" | "/" | "%" ) unary }
unary         = ( "-" | "~" ) unary | postfix
postfix       = primary { "." LOWER | "." UPPER | "." INT | call_args | "[" expr "]" | "?" }
call_args     = "(" [ arg { "," arg } [ "," ] ] ")"
arg           = [ LOWER ":" ] expr
primary       = INT | FLOAT | CHAR | STRING | RAW_STRING | "true" | "false"
              | LOWER
              | UPPER [ "[" type { "," type } "]" ]
              | "(" ")" | "(" expr ")" | "(" expr "," expr { "," expr } [ "," ] ")"
              | "[" [ expr { "," expr } [ "," ] ] "]"
              | "[" ":" "]" | "[" map_entry { "," map_entry } [ "," ] "]"
              | if | match | lambda
map_entry     = expr ":" expr
if            = "if" condition block [ "else" ( if | block ) ]
match         = "match" expr "{" [ arm { sep arm } [ sep ] ] "}"
arm           = pattern [ "if" expr ] "=>" ( expr | block )
lambda        = "fn" "(" [ param { "," param } [ "," ] ] ")" [ "->" type ] body

pattern       = pattern_alt { "|" pattern_alt }
pattern_alt   = "_" | LOWER | [ "-" ] INT | CHAR | STRING | "true" | "false"
              | [ module_path "." ] [ UPPER "." ] UPPER [ "(" pattern { "," pattern } [ "," ] ")" ]
              | "(" pattern "," pattern { "," pattern } [ "," ] ")"
```

Notes:

- The comparison operators do not chain: `a < b < c` is an error.
- A function without a body is allowed only inside the standard library, where it declares
  an intrinsic.
- In `postfix`, `"." INT` is tuple field access (`pair.0`).
- In `primary`, a `[` on the same line directly after an upper-case name starts type
  arguments (`Stack[Int].new()`), never an index.
- Parentheses around a type only group. They are needed for an optional function type:
  `(fn() -> Int)?` is a function or `None`, while `fn() -> Int?` returns an `Int?`.
- In a lambda, `->` introduces a return type only when a type follows it.
- A `{` that follows the expression of an `if`, `while`, `for` or `match` always opens the
  block. Struct values are built with parentheses (7.6), so there is no ambiguity.

## 3 Modules and names

### 3.1 Files are modules

Every `.tarn` file is a module. The *root* of a program is the directory of the file given
to the toolchain. `use lexer` loads `lexer.tarn` from the root; `use util.text` loads
`util/text.tarn`. Paths starting with `std` name the standard library (14).

`use a.b` binds the name `b`. Members are then written `b.name` and `b.Name`.
`use a.b.{Name, func}` also brings the listed members into scope unqualified. Importing an
enum by name also brings in its variants (subject to 3.3). A module is loaded once however
many times it is imported; import cycles are allowed.

Only items marked `pub` are visible outside their module. A struct field is visible
outside its module only if it is marked `pub`. All variants of a `pub` enum are visible.

### 3.2 Scopes

Items in a module may refer to each other in any order. Inside a function, a name is
visible from its declaration to the end of the enclosing block. A `let` or `var` may
shadow an earlier binding of the same name, including one in the same block.

Lookup order for a `LOWER` name: local bindings (innermost first), items of the current
module, names imported with `use m.{...}`, modules bound by `use`, the prelude (14.1).

Lookup order for an `UPPER` name: type parameters, types of the current module, imported
types, prelude types; and for variants, 3.3.

### 3.3 Variant lookup

A variant can always be written qualified: `Shape.Circle(1.0)`, `m.Shape.Circle(1.0)`.

Unqualified, `Circle(1.0)` or the pattern `Circle(r)` is resolved as follows. Collect every
enum in scope that has a variant with that name.

1. If the expected type at that position is an enum with a variant of that name, that
   enum is used, whether or not its name is in scope. In a pattern the expected type is
   the type of the matched value, so patterns never need qualification.
2. Otherwise, if exactly one enum has the variant, it is used.
3. Otherwise the name is ambiguous and must be qualified.

If a struct and a variant in scope share a name, the unqualified name means the struct.

### 3.4 Privacy and construction

A struct can be constructed (7.6) only where all of its fields are visible. A struct with a
private field can therefore be constructed only in its own module.

## 4 Types

| Type | Values |
|---|---|
| `Int` | 64-bit signed integers |
| `Float` | IEEE 754 binary64 |
| `Bool` | `true`, `false` |
| `Str` | immutable byte strings, conventionally UTF-8 |
| `()` | the unit type, with the single value `()` |
| `(A, B, ...)` | tuples of two or more values |
| `List[T]` | growable, mutable sequences |
| `Map[K, V]` | mutable maps that remember insertion order |
| `Option[T]`, written `T?` | `Some(T)` or `None` |
| `Result[T, E]` | `Ok(T)` or `Err(E)` |
| `fn(A, B) -> R` | functions and closures |
| `Never` | no values; the type of expressions that do not finish |
| named types | structs and enums, possibly with type arguments |

`T?` is exactly `Option[T]`; `T??` is `Option[Option[T]]`. In `fn(A) -> B?` the `?`
belongs to `B`.

There are no implicit conversions between types. `Never` is the one exception: an
expression of type `Never` (`return`, `break`, `continue`, a call to `panic`) is accepted
where any type is expected.

`Int`, `Float`, `Bool` and `()` are plain values. Lists, maps, structs and functions are
references to objects: assigning one or passing it to a function shares the object, it
does not copy it. `Str`, tuples and enum values cannot change, so whether they are shared
or copied cannot be observed, and an implementation may do either (10.1).

Two types are the same if they have the same constructor and the same arguments. Named
types are distinct by declaration; there are no type aliases. A type may not be
arbitrarily large (16).

## 5 Declarations

### 5.1 Functions

```tarn
fn area(w: Float, h: Float) -> Float {
  w * h
}

fn double(x: Int) -> Int => x * 2
```

Parameter types and the return type are always written. An omitted return type means `()`.
The value of a block body is the value of its last expression (6.1); `=> expr` is short for
a block containing only `expr`. Parameters are immutable bindings.

A function may have type parameters: `fn first[T](xs: List[T]) -> T?`. Type parameters
have no bounds; see 10 for what generic code may do with a value of unknown type. Type
arguments are never written at a call; they are inferred (9). A generic function may call
itself, with one limit (5.7).

### 5.2 Methods and associated functions

```tarn
fn Point.length(self) -> Float { (self.x * self.x + self.y * self.y).sqrt() }
fn Point.origin() -> Point { Point(x: 0.0, y: 0.0) }
fn Stack[T].push(self, item: T) { self.items.push(item) }
```

`fn Type.name(...)` declares a function in the namespace of `Type`. If the first parameter
is named `self` and has no type, the function is a *method*: `self` has type `Type` (with
the type parameters listed after the type name) and the function is called as
`value.name(args)`. Otherwise it is an *associated function*, called as `Type.name(args)`.

For a generic type, the type parameters are listed after the type name in the declaration
and are in scope in the signature and body. The method may add its own:
`fn List[T].map[U](self, f: fn(T) -> U) -> List[U]`.

Methods may be declared only in the module that declares the type. Two functions in the
namespace of one type may not share a name, and a method may not share a name with a field.

### 5.3 Structs

```tarn
struct Account {
  owner: Str
  var balance: Int
}
```

Fields are immutable unless declared `var`. A struct value is a reference to an object
(4): `let b = a` makes `b` and `a` the same account. Generic structs list type parameters:
`struct Pair[A, B] { first: A, second: B }`.

### 5.4 Enums

```tarn
enum Shape {
  Circle(radius: Float)
  Rect(w: Float, h: Float)
  Empty
}
```

Each variant has zero or more fields. Field names are optional and are documentation only:
variants are constructed and matched by position. Enums may be generic and recursive
(`enum Tree[T] { Leaf, Node(Tree[T], T, Tree[T]) }`), within the limit of 5.7. Enum values
are immutable.

### 5.5 Constants

`let max_depth = 64` at the top level declares a constant. The initializer must be a
constant expression: a literal, another constant, or a unary or binary operator applied to
constant expressions of type `Int`, `Float`, `Bool` or `Str` (including string literals
without interpolation). Constants are evaluated at compile time; a constant expression that
would be a runtime error is a compile error.

### 5.6 Tests

`test "description" { ... }` declares a test. Tests are run by `tarn test` (13.3) and
ignored otherwise. The body is an ordinary block of type `()`.

### 5.7 Generic recursion

A generic function or type is used with lists of type arguments: `first` with `[Int]`,
`Pair` with `[Str, Float]`. Each list is an *instance*, and a program must need only
finitely many of them. Ordinary generic recursion does: `fn count[T](xs: List[T], from:
Int) -> Int` may call `count(xs, from + 1)`, which is the instance it is already in, and
`enum Tree[T] { Leaf, Node(Tree[T], T, Tree[T]) }` contains only itself. What is not
allowed is recursion in which a type argument grows on the way round:

```tarn
fn grow[T](n: Int, x: T) -> Int => if n == 0 { 0 } else { grow(n - 1, (x, x)) }

struct Nest[T] {
  value: T
  next: Nest[List[T]]?
}
```

`grow[Int]` needs `grow[(Int, Int)]`, which needs `grow[((Int, Int), (Int, Int))]`, and so
on without end; `Nest[Int]` contains `Nest[List[Int]]`, which contains
`Nest[List[List[Int]]]`. Both are compile errors.

The rule is about the declarations, not about what runs. One declaration *uses* another
with certain type arguments in these places:

- a function uses a function it calls or names as a value (7.7), with the type arguments
  written or inferred there, and the types it *holds*: the type of each parameter, of the
  result, of each binding and of each expression;
- a struct or enum holds the types of its fields;
- a lambda is part of the function it is written in.

To hold a type is to use what a value of it is made of. Holding `List[X]` or a tuple
holds the types inside. Holding a struct or enum type `S[X]` uses `S` with `[X]`, and
holds `X` as well if a field of `S` holds its type parameter: `Box[Nest[T]]` uses
`Nest[T]` when `Box[T]` has a field of type `T`, `List[T]` or `Box2[T]` with such a
field in turn. Holding a function type holds nothing. So a field of type
`List[Nest[T]]` uses `Nest[T]`, and these two types, which name themselves with a
larger argument, use themselves nowhere:

```tarn
struct Lazy[T] {
  value: T
  next: fn() -> Lazy[List[T]]
}

struct Tag[T] {
  id: Int
}

struct Node[T] {
  value: T
  tag: Tag[Node[List[T]]]
}
```

`Node[Int]` uses `Tag[Node[List[Int]]]`, and that uses nothing more, since `Tag` has no
field of its parameter's type.

A method has the type parameters of its type, followed by its own: `fn Box[T].deeper`
has `T`, and calling it on a `Box[Box[T]]` uses it with `[Box[T]]`.

Take every type parameter of every function, struct and enum. Draw an arrow from the
parameter `P` of `f` to the parameter `Q` of `g` wherever `f` uses `g` with a type argument
for `Q` in which `P` occurs. The arrow is *growing* when that argument is more than `P`
alone: `List[P]`, `(P, P)`, `P?`, `fn() -> P`, `Pair[P, Int]`. **A program is rejected if
a growing arrow lies on a cycle of arrows.** Without such a cycle the instances are
finitely many, whatever the program is called with; with one they never are.

So these are all accepted:

```tarn
// A cycle without growth: two instances.
fn swap[A, B](n: Int, a: A, b: B) -> Str => if n == 0 { "{a} {b}" } else { swap(n - 1, b, a) }

// Growth that is not on a cycle: `B` gets `List[A]`, and nothing leads from `B` to `A`.
fn once[A, B](n: Int, a: A, b: B) -> Str => if n == 0 { "{a} {b}" } else { once(n - 1, a, [a]) }

// A larger type without a type parameter in it: no arrow at all.
fn fixed[T](n: Int, x: T) -> Str => if n == 0 { "{x}" } else { fixed(n - 1, [n]) }
```

The rule does not look at whether the function is ever called, or whether the call can be
reached: `grow` above is an error in a program that never uses it. There is one error for
each place at which a type argument grows on a cycle, in the order of the source, and it
shows the instances that follow from each other. A program that needs data nested to a
depth known only when it runs keeps it in a type that stays the same, a list or a
recursive enum.

Finitely many instances can still be more than can be made. Section 16 limits their
number, the size of the type arguments of each and of all of them together, and the size
of the types in them.

## 6 Statements

### 6.1 Blocks

A block is a sequence of statements in braces. Its value is the value of its final
statement if that is an expression, otherwise `()`. A block opens a scope.

Where no value is wanted, the value of the final expression is dropped, whatever its type,
and the block has type `()`. These places are: the body of a function or lambda that
returns `()`, the body of a loop and of a test, the block of an `if` without `else`, and a
block, `if` or `match` used as a statement (in the last two, each branch or arm).
So `fn log(xs: List[Int]) { xs.pop() }` is accepted although `pop` returns a value.

### 6.2 `let` and `var`

`let pattern = expr` evaluates `expr` and binds the names in `pattern` (8). The pattern
must be irrefutable (it must match every value of the type) unless an `else` block follows:

```tarn
let (q, r) = divmod(7, 2)
let Some(user) = find(id) else { return Err("no such user") }
```

The `else` block must have type `Never`: it must return, break, continue or panic.

`var name = expr` declares a binding that may be assigned later. A type annotation is
optional on both: `var total: Float = 0.0`.

### 6.3 Assignment

The left side must be a *place*: a `var` binding, a `var` field of a struct value
(`a.balance`), or an indexed list or map (`xs[i]`, `m[key]`). `x op= e` is `x = x op e`
with the parts of the place evaluated once. Assignment is a statement, not an expression.

Assigning to `m[key]` inserts the key if it is missing. Assigning to `xs[i]` requires
`0 <= i < xs.len()`.

### 6.4 `while`

`while cond { ... }` evaluates the block while `cond` is `true`.
`while let pattern = expr { ... }` evaluates `expr` before each round and continues while it
matches, with the pattern's names bound in the block.

A loop has type `()`. The one exception is `while true { ... }` with no `break` that
leaves it: it never finishes, and has type `Never`.

### 6.5 `for`

```tarn
for x in items { ... }          // List[T]: each element
for (key, value) in table { ... } // Map[K, V]: each entry, in insertion order
for i in 0..n { ... }           // Int range, n excluded
for i in 1..=n { ... }          // Int range, n included
```

The pattern must be irrefutable. Range bounds are evaluated once, before the loop.

A list is iterated by index: the loop reads the length again before every element, so
elements appended during the loop are visited, and removing elements may skip some. A map
loop iterates over the entries the map had when the loop started; changes made during the
loop do not affect it.

### 6.6 `break` and `continue`

They apply to the innermost enclosing loop and have type `Never`. They may not cross a
function or lambda boundary.

### 6.7 `return`

`return expr` returns from the enclosing function or lambda. `return` alone returns `()`;
the expression, if any, must start on the same line.

### 6.8 `assert`

`assert cond` stops the program with a runtime error if `cond` is `false`.
`assert cond, message` adds a `Str` message. If the condition is a comparison, the error
shows both operand values (12). The operands are evaluated once.

## 7 Expressions

Operands are evaluated left to right. Arguments are evaluated before the call.

### 7.1 Operators

From lowest to highest precedence; all binary operators are left-associative except
comparison, which does not associate.

| Operators | Operand types | Result |
|---|---|---|
| `or` | `Bool` | `Bool`; the right side is evaluated only if the left is `false` |
| `and` | `Bool` | `Bool`; the right side is evaluated only if the left is `true` |
| `not` | `Bool` | `Bool` |
| `==` `!=` | any two values of the same type | `Bool` (10.1) |
| `<` `<=` `>` `>=` | any two values of the same type | `Bool` (10.2) |
| `\|` `^` `&` | `Int` | `Int`, bitwise |
| `<<` `>>` | `Int` | `Int`; `>>` is arithmetic |
| `+` `-` | `Int`, `Float`; `+` also `Str` | same type; `Str + Str` concatenates |
| `*` `/` `%` | `Int`, `Float` | same type |
| unary `-` | `Int`, `Float` | same type |
| unary `~` | `Int` | `Int`, bitwise complement |

Both operands of an arithmetic operator must have the same type; `1 + 2.0` is an error.

**Integer arithmetic** is checked. `+`, `-`, `*` and unary `-` stop the program if the
result does not fit in 64 bits. `/` truncates toward zero and `%` has the sign of the left
operand; both stop the program if the right operand is zero, or for the single overflowing
case `Int.min / -1`. A shift count outside `0..=63` stops the program; bits shifted out by
`<<` are discarded without error.

**Float arithmetic** follows IEEE 754 and never stops the program. `%` is the remainder of
truncated division (C `fmod`).

### 7.2 Calls

`f(a, b)` calls a function or a value of function type. `value.name(a)` calls a method
(5.2); the method is looked up in the namespace of the static type of `value`.
`Type.name(a)` calls an associated function. To call a function stored in a field, write
`(value.field)(a)`.

Argument names (`name: value`) are used only when constructing a struct (7.6).

### 7.3 Fields and indexing

`value.field` reads a struct field. `tuple.0` reads a tuple element.

`xs[i]` reads element `i` of a list, `s[i]` reads byte `i` of a string as an `Int`, and
`m[key]` reads the value stored under a key. A list or string index outside `0..len`, or a
missing map key, stops the program. Use `get` (14) for a lookup that may fail.

### 7.4 `if`

`if cond { a } else { b }` is an expression. Both blocks must have the same type, which is
the type of the `if`. Without `else`, the `if` has type `()` and the value of its block
is dropped (6.1); using such an `if` where a value of another type is expected is an error.

`if let pattern = expr { a } else { b }` matches `expr` against `pattern`; the names bound
by the pattern are in scope in the first block only.

### 7.5 `match`

```tarn
match shape {
  Circle(r) => 3.14159 * r * r
  Rect(w, h) if w == h => w * w
  Rect(w, h) => w * h
  Empty => 0.0
}
```

The arms are tried in order; the first whose pattern matches and whose guard (if any) is
`true` is evaluated. All arms must have the same type. The arms must be *exhaustive*: every
possible value must be matched by some arm without a guard, or the program is rejected
with a message that lists a value not covered. An arm that can never be reached is also an
error.

### 7.6 Constructing values

- **Structs**: `Point(x: 1.0, y: 2.0)`. Every field is given exactly once, by name, in any
  order. Field expressions are evaluated in the order written.
- **Enum variants**: `Circle(2.0)`; a variant without fields is written without
  parentheses: `Empty`.
- **Tuples**: `(1, "one")`. `(e)` is just `e`; `()` is the unit value.
- **Lists**: `[1, 2, 3]`, `[]`.
- **Maps**: `["one": 1, "two": 2]`, `[:]`. If a key appears twice the last value wins, at
  the position of the first.

### 7.7 Lambdas and closures

`fn(x) => x + 1` and `fn(x: Int) -> Int { x + 1 }` are function values. Parameter and
return types may be omitted when the expected type is known (9).

A lambda may use `let` bindings, parameters and `self` from the enclosing functions. Their
values are copied into the closure when the lambda expression is evaluated. A lambda may
not use an enclosing `var` binding; copy it to a `let` first, or keep shared mutable state
in a struct or list. `return` inside a lambda returns from the lambda.

A named function may be used as a value: `xs.map(double)`. A method or associated function
may not; wrap it in a lambda.

### 7.8 The `?` operator

`expr?` unwraps success or returns early with the failure.

- If `expr` has type `Option[T]`: the enclosing function must return `Option[U]` for some
  `U`. `Some(v)?` is `v`; `None?` returns `None`.
- If `expr` has type `Result[T, E]`: the enclosing function must return `Result[U, E]` with
  the same `E`. `Ok(v)?` is `v`; `Err(e)?` returns `Err(e)`.

Inside a lambda, "the enclosing function" is the lambda. To change the error type on the
way out, use `map_err` (14.5).

## 8 Patterns

| Pattern | Matches |
|---|---|
| `_` | anything |
| `name` | anything, and binds it to `name` (immutable) |
| `42`, `-1`, `'a'`, `"text"`, `true` | a value equal to the literal |
| `Variant`, `Variant(p1, p2)` | that variant, if every field matches its sub-pattern |
| `(p1, p2)` | a tuple whose elements match |
| `p1 \| p2` | a value that matches either alternative |

A variant pattern must give one sub-pattern per field. Alternatives of `|` may not bind
names. A name may be bound only once in a pattern. Float literals are not patterns.

Exhaustiveness (7.5, 6.2) is decided on the types alone: `Bool` is covered by `true` and
`false`; an enum by all of its variants; a tuple when all combinations are covered; `Int`
and `Str` only by a pattern that matches anything. An enum without variants (`enum Void {}`)
has no values and gets no special treatment: a `match` on a `Result[Int, Void]` needs its
`Err(_)` arm like any other, and that arm counts as one that can be reached.

## 9 Type inference

Function, method, struct and enum signatures are always written in full. Inside a function
body, types are inferred:

- A binding takes the type of its initializer unless annotated.
- Type arguments of generic functions and types are inferred from the arguments and from
  the expected type. They are never written at a call: `first[Int](xs)` is an error.
- A lambda's parameter and return types are inferred from the expected function type, or
  from how the surrounding call uses them; otherwise they must be written.
- The element type of `[]`, the types of `[:]`, and the argument of `None` are inferred
  from the expected type or from later uses in the same function body.

Inference never crosses a function boundary and never invents a conversion. If a type is
still unknown at the end of the function body, the program is rejected with a request for
an annotation. A type that is inferred is limited in size like one that is written (16).

Integer literals have type `Int`, float literals `Float`; a literal is never reinterpreted
to fit its context.

## 10 Universal operations

Four operations are defined for every type. Generic code may use them on values whose type
is a type parameter.

### 10.1 Equality

`a == b` compares structure: numbers and booleans by value (floats by IEEE rules, so NaN is
not equal to itself); strings byte by byte; tuples, lists, structs and enum values element
by element (enum values must also be the same variant); maps are equal when they have the
same keys with equal values, in any order. Two function values are equal only if they are
the same object. `a != b` is `not (a == b)`.

`same(a, b)` tests identity instead. Lists, maps, structs and functions are objects: every
evaluation of a list or map literal, a struct construction or a lambda makes a new one,
and `same` is `true` when `a` and `b` are the same object. Values that cannot change have
no identity, and `same` compares what they are: `Int`, `Bool` and `()` by value, `Float` by
bit pattern, `Str` by bytes, and tuples and enum values part by part, each part with
`same`. So `same((1, xs), (1, xs))` is `true`, and `same((1, [2]), (1, [2]))` is `false`
because the two lists are different objects.

Comparing structures that contain themselves does not terminate.

### 10.2 Ordering

`a < b` orders `Int` and `Float` numerically (IEEE for floats: every comparison with NaN is
`false`), `Bool` with `false < true`, and strings by bytes. Tuples, lists and structs are
ordered lexicographically, field by field; a shorter list that is a prefix of a longer one
is smaller. Enum values are ordered first by the declaration order of their variants, then
by their fields. Inside a structure, two floats where either is NaN count as equal.

Ordering maps or function values is a runtime error.

### 10.3 Hashing

Any value may be a map key. Keys are equal in the sense of 10.1. A key must not be changed
while it is in a map (for example a list used as a key); doing so makes lookups of that key
unreliable but is otherwise safe. A float NaN key can be inserted but never found.

### 10.4 Text

`str(x)` and interpolation `"{x}"` produce the same text:

| Type | Text |
|---|---|
| `Int` | decimal digits, `-` if negative |
| `Float` | the shortest decimal that reads back as the same value; always with `.0`, a fraction or an exponent (`1.0`, `0.1`, `1e21`, `1.5e-7`); exponent form when the magnitude is below `1e-4` or at least `1e16`; `NaN`, `inf`, `-inf` |
| `Bool` | `true`, `false` |
| `Str` | the bytes themselves |
| `()` | `()` |
| tuple | `(a, b)` |
| list | `[a, b]` |
| map | `[k: v, k2: v2]`, or `[:]` when empty |
| struct | `Name(field: value, ...)` |
| enum value | `Variant` or `Variant(a, b)` |
| function | `<fn>` |

A string nested inside another value is written quoted, with `"`, `\` and control bytes
escaped: `str(["a"])` is `["a"]` and `str(Some("x"))` is `Some("x")`.

## 11 Memory

Objects are reference counted. An object is freed as soon as the last reference to it
disappears; there is no garbage collector and no finalizers, so the moment of freeing is
not observable by a program.

**Cycles leak.** If objects refer to each other in a cycle (possible only through `var`
fields, lists and maps), none of them is ever freed. There are no weak references. Break
the cycle by clearing a field or a collection before dropping the last outside reference.

A native program run with the environment variable `TARN_LEAKS=1` checks its own
reference counting. When it exits normally it writes one line to standard error,
`TARN_LEAKS: N objects alive at exit`; N is 0 unless the program made a cycle. In this
mode freed objects are kept and marked, and using one again stops the program with an
`internal error` message and status 102: that would be a mistake of the compiler, not of
the program. A freed string is filled with `~`, a freed list is empty and the fields of
any other freed object are overwritten, so that a use that only reads one shows in what
the program prints or stops the program.

## 12 Runtime errors

A runtime error stops the program at once. Standard output written so far is flushed, then
this is written to standard error and the process exits with status 101:

```
runtime error: index 7 is out of bounds for a list of length 3
  at src/main.tarn:12:9
```

The position is `path:line:column` of the start of the expression or statement that
failed, with the path as it was given to the toolchain. If the error is raised inside the
standard library, the position is that of the innermost call from the program's own code
into the library: for `xs.map(fn(x) => 10 / x)` a division by zero is reported at `10 / x`,
and for `xs.map(fn(x) => x.unwrap())` a failing `unwrap` at `x.unwrap()`. A stack overflow
is reported at a call that was being made when the stack ran out.

| Cause | Message |
|---|---|
| integer overflow | ``integer overflow in `+` `` (and `-`, `*`, `/`, `%`, negation, `abs`, `pow`) |
| division or remainder by zero | `division by zero` |
| shift count out of range | `shift count N is out of range` |
| list index | `index N is out of bounds for a list of length M` |
| string index | `index N is out of bounds for a string of length M` |
| missing map key | `key K is not in the map` (K as text, strings quoted) |
| failed `assert` | `assertion failed: SOURCE`, or `assertion failed: SOURCE: MESSAGE`; for a comparison two more lines follow, `  left:  L` and `  right: R`, with the operand values as text (10.4) |
| `panic(msg)` | `msg` |
| `unwrap` and friends | see 14.5 |
| arguments out of range | `slice A..B is out of bounds for a string of length M` (also `for a list`), `insert position N is out of bounds for a list of length M`, `byte value N is not in 0..=255`, `` `split` needs a separator that is not empty `` (also `` `split_once` ``), `` `repeat` needs a count that is not negative, got N `` (also `` `filled` ``), `` `pow` needs an exponent that is not negative, got N `` |
| ordering maps or functions | `maps cannot be ordered`, `functions cannot be ordered` |
| float to integer | `float F does not fit in an Int` |
| recursion too deep | `stack overflow` |
| allocation failure | `out of memory` |

Runtime errors cannot be caught.

## 13 Programs and tests

### 13.1 `main`

A program is a module with a function `main`. Its signature is one of:

```tarn
fn main()
fn main(w: World)
```

with return type `()`, `Int` or `Result[(), E]` for any `E`.

- Returning `()` or `Ok(())` exits with status 0.
- Returning an `Int` exits with that status (the operating system keeps the low 8 bits).
- Returning `Err(e)` writes `error: ` followed by the text of `e` to standard error and
  exits with status 1.

### 13.2 The world

`main`'s `World` is the program's only source of authority over its surroundings (14.6).
Code that is not given a capability cannot perform the matching kind of I/O.

### 13.3 Tests

`tarn test PATH...` runs every `test` block in the given files, or in all `.tarn` files
under the given directories, each as if it were a function `fn() -> ()`. Each file is
checked as a program root; the tests of the modules it imports are not run with it. A test
fails if it ends in a runtime error. The runner prints one line per test and a summary:

```
ok    tests/std/list.tarn: push and pop
FAIL  tests/std/list.tarn: sort
      assertion failed: xs == [1, 2]
        left:  [2, 1]
        right: [1, 2]
      at tests/std/list.tarn:14:3

2 tests: 1 passed, 1 failed
```

It exits with status 1 if any test failed or any file has errors. Tests have no world;
they build a `Sandbox` (14.6) when they need one.

`tarn test --native PATH...` compiles the tests of each file to machine code and runs
each test in a process of its own. The output is the same.

## 14 Standard library

The library is written in Tarn over a small set of intrinsics. Positions inside it are
never reported; see 12.

### 14.1 Prelude

These names are in scope in every module without `use`:

- Types: `Int Float Bool Str List Map Option Result Never`, the variants
  `Some None Ok Err`, and `World Out In Fs Proc Clock Env Output Sandbox`.
- Functions:

| Function | Meaning |
|---|---|
| `panic(message: Str) -> Never` | stop with a runtime error |
| `str[T](value: T) -> Str` | text of any value (10.4) |
| `same[T](a: T, b: T) -> Bool` | identity (10.1) |
| `debug[T](value: T)` | write `[path:line:column] text` to standard error, with the position of the call |
| `min[T](a: T, b: T) -> T`, `max[T](a: T, b: T) -> T` | by the ordering of 10.2 |

### 14.2 `Int` and `Float`

| Method | Meaning |
|---|---|
| `Int.abs() -> Int` | absolute value; overflow for `Int.min` |
| `Int.pow(exp: Int) -> Int` | checked power; `exp` must not be negative |
| `Int.to_float() -> Float` | nearest float |
| `Int.wrap_add(o)`, `wrap_sub(o)`, `wrap_mul(o)` | two's-complement arithmetic without overflow checks |
| `Int.to_hex() -> Str` | lower-case hexadecimal of the 64-bit pattern, no prefix |
| `Float.abs()`, `floor()`, `ceil()`, `round()`, `trunc()`, `sqrt()` | `round` rounds halves away from zero |
| `Float.pow(e: Float)`, `exp()`, `ln()`, `sin()`, `cos()` | |
| `Float.is_nan() -> Bool` | |
| `Float.to_int() -> Int` | truncates toward zero; runtime error for NaN or out of range |
| `Float.fixed(digits: Int) -> Str` | text with exactly `digits` (0–30) decimals, rounded half to even on the exact binary value |

Constants `Int.max` and `Int.min` are written as the associated functions `Int.max()` and
`Int.min()`.

### 14.3 `Str`

Positions and lengths are in bytes.

| Method | Meaning |
|---|---|
| `len() -> Int`, `is_empty() -> Bool` | |
| `slice(start: Int, end: Int) -> Str` | bytes `start..end`; runtime error unless `0 <= start <= end <= len` |
| `find(part: Str) -> Int?` | position of the first occurrence |
| `contains(part)`, `starts_with(part)`, `ends_with(part)` | `Bool` |
| `strip_prefix(part: Str) -> Str?`, `strip_suffix(part: Str) -> Str?` | the text without `part` at its start or end; `None` if it is not there |
| `split(sep: Str) -> List[Str]` | pieces between separators; `sep` must not be empty |
| `split_once(sep: Str) -> (Str, Str)?` | what is before and after the first `sep`; `None` if there is none; `sep` must not be empty |
| `lines() -> List[Str]` | split at `\n`, dropping one trailing `\r` per line and a final empty line |
| `trim()`, `trim_start()`, `trim_end()` | remove ASCII whitespace |
| `replace(from: Str, to: Str) -> Str` | every occurrence |
| `repeat(times: Int) -> Str` | |
| `to_upper()`, `to_lower()` | ASCII letters only |
| `pad_left(width: Int)`, `pad_right(width: Int)` | pad with spaces to at least `width` bytes |
| `to_int() -> Int?` | optional `-`, then decimal digits; `None` on anything else or overflow |
| `to_float() -> Float?` | optional sign, digits, then optionally `.` and digits, then optionally an exponent (`e`, optional sign, digits); `"3"` is accepted and gives `3.0` |
| `bytes() -> List[Int]` | |
| `chars() -> List[Int]` | code points; an invalid UTF-8 byte yields 65533 |
| `join(parts: List[Str]) -> Str` | `", ".join(names)` |
| `Str.from_bytes(bytes: List[Int]) -> Str` | each value must be in `0..=255` |
| `Str.from_chars(chars: List[Int]) -> Str` | UTF-8 encoding; invalid code points become U+FFFD |

### 14.4 `List[T]` and `Map[K, V]`

| Method | Meaning |
|---|---|
| `len()`, `is_empty()` | |
| `push(item: T)` | append |
| `pop() -> T?` | remove and return the last element |
| `get(index: Int) -> T?` | `None` when out of range |
| `first() -> T?`, `last() -> T?` | |
| `insert(index: Int, item: T)` | `0 <= index <= len` |
| `remove(index: Int) -> T` | runtime error when out of range |
| `clear()` | |
| `extend(other: List[T])` | append all elements of `other` |
| `slice(start: Int, end: Int) -> List[T]` | a new list |
| `copy() -> List[T]` | a new list with the same elements |
| `List.filled(count: Int, item: T) -> List[T]` | a new list of `count` elements, each of them `item` (the same object, not copies); `count` must not be negative |
| `contains(item: T) -> Bool`, `index_of(item: T) -> Int?` | by `==` |
| `reverse()` | in place |
| `sort()` | in place, stable, by the ordering of 10.2 |
| `sort_by(less: fn(T, T) -> Bool)` | in place, stable |
| `map[U](f: fn(T) -> U) -> List[U]` | |
| `filter(keep: fn(T) -> Bool) -> List[T]` | |
| `fold[A](start: A, f: fn(A, T) -> A) -> A` | |
| `each(f: fn(T))` | |
| `any(check: fn(T) -> Bool)`, `all(check: fn(T) -> Bool)` | `Bool` |
| `find(check: fn(T) -> Bool) -> T?` | first match |

| Method | Meaning |
|---|---|
| `len()`, `is_empty()` | |
| `get(key: K) -> V?` | |
| `get_or(key: K, fallback: V) -> V` | |
| `has(key: K) -> Bool` | |
| `set(key: K, value: V)` | same as `m[key] = value` |
| `remove(key: K) -> V?` | |
| `keys() -> List[K]`, `values() -> List[V]`, `entries() -> List[(K, V)]` | in insertion order |
| `clear()` | |

Setting an existing key keeps its position. Removing a key and setting it again puts it at
the end.

### 14.5 `Option[T]` and `Result[T, E]`

```tarn
pub enum Option[T] { Some(T), None }
pub enum Result[T, E] { Ok(T), Err(E) }
```

| Method | Meaning |
|---|---|
| `Option.is_some()`, `is_none()` | |
| `Option.unwrap() -> T` | runtime error `unwrap on None` |
| `Option.expect(message: Str) -> T` | runtime error `message` |
| `Option.unwrap_or(fallback: T) -> T` | |
| `Option.map[U](f: fn(T) -> U) -> U?` | |
| `Option.ok_or[E](error: E) -> Result[T, E]` | |
| `Result.is_ok()`, `is_err()` | |
| `Result.unwrap() -> T` | runtime error `unwrap on Err(...)` with the text of the error |
| `Result.expect(message: Str) -> T` | runtime error `message: ...` |
| `Result.unwrap_or(fallback: T) -> T` | |
| `Result.map[U](f: fn(T) -> U) -> Result[U, E]` | |
| `Result.map_err[F](f: fn(E) -> F) -> Result[T, F]` | |
| `Result.ok() -> T?` | |

### 14.6 The world (`std.world`, in the prelude)

```tarn
pub struct World {
  pub args: List[Str]   // arguments after the program name
  pub env: Env
  pub out: Out          // standard output
  pub err: Out          // standard error
  pub input: In         // standard input
  pub fs: Fs
  pub proc: Proc
  pub clock: Clock
}
```

The capability types `Out`, `In`, `Fs`, `Proc`, `Clock` and `Env` have private fields, so
they cannot be constructed outside `std.world` (3.4).

| Method | Meaning |
|---|---|
| `Out.write(text: Str)` | write bytes |
| `Out.print(text: Str)` | write bytes and a newline |
| `Out.flush()` | output is buffered; it is flushed at exit and before reading input |
| `In.read_line() -> Str?` | next line without its newline; `None` at end of input |
| `In.read_all() -> Str` | everything that remains |
| `In.lines() -> List[Str]` | everything that remains, as lines |
| `Fs.read(path: Str) -> Result[Str, Str]` | whole file |
| `Fs.write(path: Str, data: Str) -> Result[(), Str]` | create or replace |
| `Fs.append(path: Str, data: Str) -> Result[(), Str]` | |
| `Fs.exists(path: Str) -> Bool`, `Fs.is_dir(path: Str) -> Bool` | |
| `Fs.list(path: Str) -> Result[List[Str], Str]` | entry names, sorted |
| `Fs.make_dir(path: Str) -> Result[(), Str]` | |
| `Fs.remove(path: Str) -> Result[(), Str]` | a file or an empty directory |
| `Fs.sub(dir: Str) -> Fs` | the same file system restricted to `dir`: paths are relative to it and nothing outside it can be reached (see below) |
| `Fs.read_only() -> Fs` | the same file system without the writing operations |
| `Proc.run(program: Str, args: List[Str]) -> Result[Output, Str]` | run to completion, capturing output |
| `Clock.now_ms() -> Int` | milliseconds since the Unix epoch (on AetherOS, which has no clock: since the program started, 15.5) |
| `Clock.sleep_ms(ms: Int)` | |
| `Env.get(name: Str) -> Str?` | |

`Output` is `pub struct Output { pub code: Int, pub out: Str, pub err: Str }`.

Error strings have the form `path: reason`, where the reason is one of
`no such file or directory`, `permission denied`, `is a directory`, `not a directory`,
`already exists`, `directory not empty`, `read-only file system`, `no space left`,
`name too long`, `argument list too long`, `not a program`,
`path leaves the sandbox`, `symbolic link leaves the sandbox`,
`too many symbolic links`, `not supported by this system`, `operation not permitted`,
`try again`, or `error N` with the system error number.

**Restricted file systems.** `fs.sub(dir)` is a file system that reaches what is in
`dir` and nothing else. This holds for every operation, for every path, and for
whatever is in the directory, at the time of the operation:

- *The path as written.* A leading `/` means `dir` itself. `.` and empty parts are
  dropped, and a `..` takes back the part before it; this is done on the text, before
  anything is looked up. A `..` with nothing left to take back would climb above `dir`:
  the operation fails with `path leaves the sandbox`, and `exists` and `is_dir` are
  false.
- *Symbolic links.* A link is followed while the way stays in `dir`: a link to a file
  or a directory in `dir`, also one written with `..`, works as it does anywhere. A link
  that leads out of `dir` is not followed, whether it is the last name of the path or a
  directory on the way, and whether what it points to exists or not: the operation fails
  with `symbolic link leaves the sandbox`, and `exists` and `is_dir` are false. So
  nothing outside is read, listed, written, made or removed, and `write` and `append`
  create no file outside through a link to a name that is not there yet. What counts is
  every step of the way, not where it ends: a link whose target begins with `/` leads
  out, even if the target lies in `dir`, and so does one that climbs above `dir` and
  comes back (`../dir/file`), and so do the links of `/proc` that stand for a place
  (`/proc/self/cwd`, `/proc/self/root`). A link itself is a name in the directory:
  `remove` removes the link and never what it points to, and `list` gives its name.
- *No moment in between.* The path is not examined first and used afterwards. The
  system itself resolves it from the open directory and refuses the step that would lead
  out, so a link put in place while the operation runs is refused like one that was
  there before, and a link that stays inside works whatever else is renamed meanwhile.
  On Linux this is `openat2` with `RESOLVE_BENEATH`, which needs Linux 5.6; on an older
  system every operation of a restricted file system fails with `not supported by this
  system` (with `operation not permitted` where the system forbids the call instead),
  `exists` and `is_dir` are false, and nothing weaker is tried instead.
- *The directory.* `dir` is named by the file system `sub` is called on. On the file
  system `main` is given it is an ordinary path, which may itself go through links.
  `sub` does not look at it: it is looked up at each operation, and it must be a
  directory then. If nothing is there, every operation fails with `no such file or
  directory`, and if a file is there, with `not a directory`, whatever the path;
  `exists` and `is_dir` are false. The empty path is the directory itself, and its name
  is not in the directory: no operation makes, reads, replaces or removes what has that
  name. `read("")`, `write("", ..)` and `append("", ..)` fail with `is a directory`,
  `make_dir("")` with `already exists`, and `remove("")` with `permission denied`.
- *A part of a part.* `fs.sub(a).sub(b)` is held by both: `b` is looked up in `a` by
  these rules, and the paths in `b`. If `b` climbs above `a` as written, the result is a
  file system that is empty and cannot be written.

`read_only` keeps the restriction, and `sub` keeps `read_only`. The file system of a
`Sandbox` has no links and follows the first and the last two rules.

**Sandbox.** `Sandbox.new()` builds a world that is entirely in memory: an empty file
system, no arguments, no environment, empty input, a clock that starts at 0 and advances
only by `sleep_ms`, and a `Proc` whose `run` always fails. It needs no capability, because
it grants none.

| Member | Meaning |
|---|---|
| `box.world` | the sandbox `World` |
| `box.output() -> Str` | everything written to `world.out` so far |
| `box.errors() -> Str` | everything written to `world.err` so far |
| `box.set_input(text: Str)` | the contents of `world.input` |
| `box.set_env(name: Str, value: Str)` | |

Files are seeded through `box.world.fs`, arguments through `box.world.args`.

### 14.7 Other modules

These are imported with `use`. All four are written in Tarn.

**`std.json`** reads and writes JSON (RFC 8259).

```tarn
pub enum Json {
  Null
  Bool(Bool)
  Num(Float)
  Text(Str)
  Arr(List[Json])
  Obj(Map[Str, Json])   // fields in the order they were first seen
}
```

| Function | Meaning |
|---|---|
| `parse(text: Str) -> Result[Json, Str]` | one value, with nothing but white space around it. Only what the standard allows is accepted: no comments, no trailing commas, no single quotes, no numbers like `01` or `.5`. Of two fields with the same name the last counts. A `\u` escape that is half a surrogate pair becomes U+FFFD. Arrays and objects may nest 500 deep. The error reads `line L, column C: what is wrong`; columns count characters |
| `Json.to_str() -> Str` | compact text, no white space |
| `Json.pretty(indent: Int) -> Str` | one element or field per line, `indent` spaces per level; empty arrays and objects stay `[]` and `{}`. No newline at the end |
| `Json.get(name: Str) -> Json?` | the field of an object; `None` if there is none or the value is not an object |
| `Json.at(index: Int) -> Json?` | the element of an array, in the same way |
| `Json.is_null() -> Bool` | |
| `Json.as_bool() -> Bool?`, `as_num() -> Float?`, `as_str() -> Str?`, `as_list() -> List[Json]?`, `as_map() -> Map[Str, Json]?` | the value inside, if the value is of that kind |
| `Json.as_int() -> Int?` | a number that is whole and below 2^53 in size |

Numbers are written as the shortest text that reads back to the same `Float`; a whole
number below 10^15 in size is written without a fraction, and NaN and the infinities,
which JSON does not have, as `null`. In strings, `"`, `\` and the characters below U+0020
are written as escapes; everything else is written as it is.

**`std.path`** works on paths as text, with `/` between the pieces. It never looks at
the file system.

| Function | Meaning |
|---|---|
| `join(a: Str, b: Str) -> Str` | `a/b`; an empty side is left out, and an absolute `b` stands for itself |
| `base(path: Str) -> Str` | the last piece: `base("src/main.tarn") == "main.tarn"`, `base("src/") == "src"`, `base("/") == "/"` |
| `dir(path: Str) -> Str` | everything before the last piece: `dir("src/main.tarn") == "src"`, `dir("main.tarn") == "."`, `dir("/x") == "/"` |
| `ext(path: Str) -> Str` | the extension of the last piece without its dot, or `""`: `ext("a.tar.gz") == "gz"`, `ext(".profile") == ""` |
| `stem(path: Str) -> Str` | the last piece without its extension |
| `is_absolute(path: Str) -> Bool` | starts with `/` |
| `clean(path: Str) -> Str` | the shortest path that means the same: no empty pieces, no `.`, and `..` removes the piece before it. A relative path may keep `..` at its start; the result is never empty (`"."`) |

**`std.char`** sorts characters into kinds. A character is its code point, an `Int`
(1.4). These functions know the ASCII characters; a code point outside ASCII is of no
kind and has no other case.

| Function | Meaning |
|---|---|
| `is_digit(c: Int) -> Bool` | `0` to `9` |
| `is_upper(c)`, `is_lower(c)`, `is_alpha(c)` | letters `A` to `Z`, `a` to `z`, either |
| `is_alnum(c)` | a letter or a digit |
| `is_word(c)` | a letter, a digit or `_` |
| `is_space(c)` | space, tab, line feed, vertical tab, form feed, carriage return |
| `is_punct(c)` | visible and neither a letter nor a digit |
| `to_upper(c: Int) -> Int`, `to_lower(c: Int) -> Int` | the other case of a letter; anything else unchanged |
| `digit(c: Int, base: Int) -> Int?` | what the digit is worth in a base from 2 to 36: `digit('f', 16) == Some(15)`, `digit('8', 8) == None` |
| `to_str(c: Int) -> Str` | the character as a string, in UTF-8 |

**`std.args`** is a small parser for `World.args`.

```tarn
pub struct Parsed {
  pub flags: Map[Str, Str]   // the options given; a switch maps to ""
  pub rest: List[Str]        // the other arguments, in order
}
```

`parse(args: List[Str], flags: List[Str]) -> Result[Parsed, Str]`. Each entry of `flags`
describes one option: its names separated by `|`, and a `=` at the end if it takes a
value, as in `["help|h", "count|n=", "ignore-case|i"]`. A name of one character is
written `-n` on the command line, a longer one `--count`; in the result the option is
known by its first name.

- A value follows as the next argument or directly: `--count 5`, `--count=5`, `-n 5`, `-n5`.
- Switches of one character may be written together, and the last may take a value: `-in 5`.
- `--` ends the options; everything after it goes to `rest`. A lone `-` is not an option.
- An option given twice keeps its last value.
- Errors: ``unknown option `--x` ``, ``option `--count` needs a value``,
  ``option `--help` takes no value``.

| Method | Meaning |
|---|---|
| `Parsed.has(name: Str) -> Bool` | the option was given |
| `Parsed.get(name: Str) -> Str?`, `get_or(name: Str, fallback: Str) -> Str` | its value |
| `Parsed.int(name: Str, fallback: Int) -> Result[Int, Str]` | its value as a whole number; `fallback` if it was not given |

## 15 Toolchain

```
tarn run   [--native] FILE [ARGS...]
                              run with the interpreter (--native: compile, then run)
tarn build [--target linux|aetheros] FILE [-o OUT]
                              compile to a static executable (15.3, 15.5)
tarn check PATH...            report errors without running
tarn fmt   [--check] FILES    rewrite files in the standard style
tarn test  [--native] PATH... run tests
tarn repl                     interactive session
tarn lsp                      language server on standard input/output
```

Diagnostics go to standard error. `check`, `run` and `build` exit with status 1 if the
program has errors, and every command exits with status 2 if it is used wrongly or a file
cannot be read. `run` otherwise exits with the status of the program (13.1), which is 101
after a runtime error (12). A program that `tarn` runs ends when that `tarn` does, compiled
or not. Its arguments reach it as the bytes they are, text or not; every other argument of
`tarn` has to be UTF-8. A program that writes to a pipe which nobody reads any more is
ended by the system as any program is (on Linux by the signal `SIGPIPE`, which a shell
shows as status 141), on both backends.

`tarn check` takes files and directories; a directory stands for every `.tarn` file below
it. Each file is checked as the root of a program (3.1), together with the modules it
imports. A file that another of the given files imports is checked as a module of that
program only, because the modules it names are found from that program's root.

After a syntax error the checker goes on: the rest of the file is still checked, except
the bodies of the functions in which a syntax error lies.

### 15.1 Standard style

`tarn fmt` rewrites a file in the one standard style; there are no options. With `--check`
it changes nothing, prints the names of the files that are not in standard style and exits
with status 1 if there are any. `tarn fmt -` formats standard input to standard output. A
file with syntax errors is reported and left alone.

- Two spaces of indentation, lines up to 100 columns, one statement per line, one blank
  line between top-level items. Consecutive `use` lines, constants and one-line `=>`
  functions may stay together.
- A bracketed list that does not fit is written one element per line with a trailing comma.
  A chain of operators that does not fit continues on indented lines that start with the
  operator; if the chain contains `-`, the lines end with the operator instead (1.6). A
  chain of two or more method calls that does not fit breaks before each `.`.
- Struct fields, enum variants and match arms go one per line. A block that contains
  statements is never on one line, with two exceptions: the branches of an `if`/`else`
  used as a value when each is a single expression (`if a { 1 } else { 2 }`), and blocks
  inside a string interpolation, which has to stay on its line.
- Comments stay where they are: before the line they precede, or at the end of the line
  they follow.
- A raw string is kept character for character, also where it runs over several lines:
  its lines are text, not code, and are never indented or trimmed.
- The layout depends only on the code and its comments, with two exceptions: blank lines
  between statements are kept (at most one in a row), and a list or map literal written
  with a line break after `[` stays one element per line.

Formatting is idempotent: formatting formatted code changes nothing. It never changes the
meaning of a program: the formatted file has the same syntax tree as the original.

### 15.2 The interactive session

`tarn repl` reads inputs and runs them one after another in one session.

- A statement is run. An expression is run and its value is written as text, strings
  quoted, unless it is `()`.
- `let` and `var` at the top level declare variables of the session. They stay for the
  following inputs, and may be declared again with another type.
- `fn`, `struct`, `enum` and `use` declare as in a file. A name may be declared again; the
  new declaration replaces the old one for everything in the session's module, which is
  checked again as a whole. If the module would no longer check, the input is refused and
  nothing changes. Values keep working whatever happens to the declarations they came
  from: a closure made from a function that was later replaced still runs the old code.
  A variable whose type is declared again is forgotten, with a note.
- The session has a `World`, in the variable `w`.
- An input goes on to the next line while a bracket or a raw string is open or the line ends in a token
  that cannot end a statement (1.6); an empty line ends it regardless.
- An input with errors changes nothing. A runtime error ends the input, not the session;
  variables keep the values they had before the input, but changes already made to shared
  objects stay.
- Lines starting with `:` are commands: `:type EXPR` writes the type of an expression
  without running it, `:vars` lists the variables, `:reset` starts over, `:help`, `:quit`.

Prompts are written only when standard input is a terminal.

### 15.3 Native programs

`tarn build FILE` writes an executable named like the file without `.tarn` into the
current directory; `-o OUT` names another place. The program is for x86-64 Linux, linked
statically, and needs nothing installed where it runs. Building needs the system linker
`ld`; the environment variable `TARN_LD` names another linker. `--target linux` says the
same as no `--target`; `--target aetheros` is in 15.5.

A native program behaves as the same program run by the interpreter: the same output,
the same exit status, the same runtime errors with the same messages and positions
(12). Two things may differ, and no program should depend on them: how deep recursion
can go before `stack overflow`, and what happens when memory runs out (`runtime error:
out of memory`, without a position, in a native program).

### 15.4 The language server

`tarn lsp` serves an editor over standard input and output with the Language Server
Protocol. It keeps the text of the open documents, as the editor has them, and checks
them again after every change with the checker of `tarn check`.

| Request | Answer |
|---|---|
| a document is opened, changed, saved or closed | the diagnostics of every file of the programs concerned, as far as they changed. A diagnostic carries the message, the label and the help of the error as `tarn check` prints them; notes that point at another place are related information |
| hover | what the name under the cursor is: a local with its type, a function with its signature, a field, a type with its fields or variants, a variant, a constant with its value, a module. The comment lines directly above a declaration are shown as its documentation |
| go to definition | where the name under the cursor is declared: the name in the declaration, or the start of the file for a module. For a name of the standard library, a copy of the library's source |
| formatting | the document as `tarn fmt` would write it; nothing for a document with syntax errors |
| document symbols | the functions, methods, types with their fields and variants, constants and tests of the document |

Which program a document belongs to:

1. If another open document imports it, directly or not, it is a module of that
   document's program.
2. Otherwise it is checked as the main file of a program of its own (3.1).
3. If that fails because one of its own imports cannot be found, the `.tarn` files in
   the up to four directories above it, within the editor's workspace, are tried as main
   files; the first whose program contains the document is used. This is what makes a
   module in a subdirectory work, whose imports are named from the main file's directory.

Positions are exchanged in UTF-16 code units, the protocol's default, and documents as
whole texts. The server never fails on a request: a request it cannot answer gets `null`,
one it does not know an error response. It exits with status 0 after `shutdown` and
`exit`, and with status 1 if the input ends without them.

Editor setups and a tree-sitter grammar for highlighting are in `editors/`.

### 15.5 Programs for AetherOS

`tarn build --target aetheros FILE` compiles the program for
[AetherOS](https://github.com/5ee5/aetheros): a static x86-64 executable at address
0x400000, started by that system's C library (tinylibc) and using it for every system
call. tinylibc is compiled from the AetherOS sources at each build, with the flags the
system's own build uses, so the sources must be at hand: in the directory `--aetheros
DIR` names, else the one in the environment variable `TARN_AETHEROS`, else `../aetheros`.
Nothing is written into that directory. Building needs `gcc`, `nasm`, `ar` and `ld`
(`TARN_CC`, `TARN_NASM`, `TARN_AR` and `TARN_LD` name others).

The language is the same and so is the standard library; `main` gets a `World` like any
other. What the system does not have shows in what the world can do:

- **Memory.** AetherOS has no call that gives a running program more memory. A program
  brings its memory with it: `--memory MIB` (8 to 1024; 64 if not given) says how much. A
  quarter of it, at most 8 MiB, is the stack and the rest is the heap. The program's file
  is no larger for it, but the system sets all of it aside when the program starts. When
  the heap is used up the program ends with `runtime error: out of memory`. The file
  itself may be at most 4 MiB, which `tarn build` checks.
- **Arguments.** The system passes a program its name and at most 15 arguments of at
  most 255 bytes each.
- **Environment.** There is none: `Env.get` gives `None` for every name.
- **Clock.** There is no clock to ask. `Clock.now_ms` gives the milliseconds since the
  program started, counted with the processor's time-stamp counter. The counter's speed
  is measured against a sleep when `now_ms` is first called, which makes that call take
  about 35 ms, and the result is right to a few percent. `sleep_ms` is the system's.
- **Files.** All of `Fs` works. A path may be at most 511 bytes, and `Fs.list` gives at
  most the names that fit in 64 KiB. There are no symbolic links, so the path as written
  is all that `Fs.sub` has to hold (14.6). The system says only that an operation failed; the
  reason in the error string is worked out afterwards from what is there, and is
  `permission denied` where nothing else explains the failure.
- **Programs.** `Proc.run` looks for a name without `/` in `/bin`. Only the standard
  output of the program is collected: `Output.err` is always empty, and what the program
  writes to standard error appears on the console. Its standard input is the console.
  More than 15 arguments, or one longer than 255 bytes, is the error `argument list too
  long`.
- **Input.** Standard input is the console unless a pipe was given: it comes line by
  line and ends with Ctrl+D at the start of a line.

Runtime errors are reported as everywhere (12), on standard error and with status 101.
The check of reference counting (11, `TARN_LEAKS=1`) is switched on by the environment
and so cannot be asked for here.

## 16 Limits

- Source files up to 4 GiB. A function has at most 255 parameters, a struct or a variant
  at most 255 fields, an enum at most 4096 variants. More is a compile error.
- Expressions, blocks, types and patterns may be nested at most 100 levels deep, counted
  together. Deeper nesting is a compile error. String interpolations nest at most 16 deep.
- A type may have at most 10,000 *parts*, where each type counts as one part and each
  type inside it as another: `(Int, List[Str])` has four, and so has `fn(Int, Str) ->
  Bool`. The result of a function type is a part also where it is not written: `fn(Int,
  Str)` is `fn(Int, Str) -> ()` and has four as well. This holds for every type in a
  program, written or inferred (9): the type of
  each expression and each binding, each type argument, and the type of what each
  pattern is matched against. It takes no recursion to get there: of the bindings `let a1
  = (a0, a0)`, `let a2 = (a1, a1)` and so on, the thirteenth has a type of 16,383 parts
  where `a0` is an `Int`. A larger type is a compile error, the same for `check`, `run`
  and `build`, whether or not the code is ever run. It is reported once, at the
  expression, the pattern or the written type that has it: what is made of a type that
  was reported is not reported as well, nor is another type that is too large inside an
  expression that was. A type that cannot be told (9) is not an error where it is a part
  of the type that was reported, or would have been known through it; anywhere else it
  is the error that it always is, inside that expression too.
  A part of a type that is not known yet counts as one part until it is; where a type
  gets too large only then, the error is at the expression or pattern whose type it is
  and names the place that made the part known, or it is at that place, if the type is
  not that of an expression or a pattern but what a type argument would have to be.
- A program may need at most 100,000 instances of generic functions and types (5.7), and
  the type arguments of one instance may have at most 10,000 parts together. The type
  arguments of all instances of a program may have at most 2,000,000 parts together,
  where a type counts for every instance that has it. What
  is counted is what the functions, structs and enums without type parameters use, what
  that uses, and so on, whether or not `main` reaches it, those of the standard library
  included; a generic declaration that nothing uses has no instances. The standard
  library needs a little over a hundred parts for itself, so 199 instances with a type
  of 10,000 parts are as many as a program can have, or nearly 100,000 with twenty parts
  each. More is a compile
  error, the same for `check`, `run` and `build`, at the place that needs the instance
  that is too large, one too many, or the one with which they are too much together.
  What the standard library needs for itself is counted first, so that instance is one
  that the program needs, and the place is in the program: where it is the standard
  library that needs the instance, for something of its own that the program uses, the
  error is where the program uses that.
- No type of an instance may have more than 10,000 parts either. The body of a generic
  function and the fields of a generic type are checked once, with each type parameter
  as one part, and they are used with the type arguments in place of the parameters: in
  `fn f[T](x: T)` the expression `(x, x)` has a type of three parts, and of seven in the
  instance `f[(Int, Int)]`. The error is at the expression, the function or the field of
  the generic declaration, and it names the instance and the way to it. Where the
  declaration is one of the standard library, the error is at the place in the program
  that needs the instance.
- A message shows a type whole if that is at most 1,000 characters. A longer one is
  shown in fewer than 400, however large or deep it is: its beginning, or, where the
  message is about a place inside it, that place and the way to it, with `...` for what
  is beside the way and for the outer part of a way that is long, and a note that says
  how deep the place is. The place is the first at which two types cannot be the same,
  or the first that is not known; two types that differ there in how many elements or
  parameters they have are shown with a note that has the two numbers. A part that is
  not known, or that had an error of its own, is written `_`. The parameters of a
  function are listed whole up to 1,000 characters as well; a longer list has the
  beginning of each type, and says how many it leaves out.
- The native stack is finite; deep recursion ends in the `stack overflow` runtime error.
  The depth at which this happens is not specified and differs between backends.
- On AetherOS (15.5): a program has the memory it was built with and no more, at most 15
  arguments, no environment and no clock but one that counts from its start.
