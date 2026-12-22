//! Parser tests: operator precedence, the newline rules, and recovery.

use tarn::ast::*;
use tarn::parser;
use tarn::source::FileId;

/// An expression as a fully parenthesised prefix form, which shows how the
/// parser grouped it.
fn show(e: &Expr) -> String {
    match &e.kind {
        ExprKind::Int(n) => n.to_string(),
        ExprKind::Float(x) => format!("{x:?}"),
        ExprKind::Char(c) => format!("#{c}"),
        ExprKind::Bool(b) => b.to_string(),
        ExprKind::Str(pieces) => {
            let parts: Vec<String> = pieces
                .iter()
                .map(|p| match p {
                    StrPiece::Lit { value, .. } => String::from_utf8_lossy(value).into_owned(),
                    StrPiece::Expr(e) => format!("{{{}}}", show(e)),
                    StrPiece::Raw(text) => text.clone(),
                })
                .collect();
            format!("\"{}\"", parts.join(""))
        }
        ExprKind::Name(n) => n.clone(),
        ExprKind::TypeName { name, args } => {
            if args.is_empty() {
                name.clone()
            } else {
                format!("{name}[{}]", args.len())
            }
        }
        ExprKind::Unit => "()".to_string(),
        ExprKind::Paren(inner) => format!("(paren {})", show(inner)),
        ExprKind::Tuple(items) => format!("(tuple {})", list(items)),
        ExprKind::List { items } => format!("(list {})", list(items)),
        ExprKind::Map { entries } => {
            let parts: Vec<String> = entries
                .iter()
                .map(|(k, v)| format!("{}:{}", show(k), show(v)))
                .collect();
            format!("(map {})", parts.join(" "))
        }
        ExprKind::Unary { op, expr } => {
            let op = match op {
                UnOp::Neg => "neg",
                UnOp::BitNot => "~",
                UnOp::Not => "not",
            };
            format!("({op} {})", show(expr))
        }
        ExprKind::Binary { op, lhs, rhs } => {
            format!("({} {} {})", op.symbol(), show(lhs), show(rhs))
        }
        ExprKind::Field { base, name } => format!("(. {} {})", show(base), name.name),
        ExprKind::TupleField { base, index, .. } => format!("(. {} {index})", show(base)),
        ExprKind::Call { callee, args } => {
            let parts: Vec<String> = args
                .iter()
                .map(|a| match &a.name {
                    Some(n) => format!("{}={}", n.name, show(&a.value)),
                    None => show(&a.value),
                })
                .collect();
            format!("(call {} {})", show(callee), parts.join(" ")).replace(" )", ")")
        }
        ExprKind::Index { base, index } => format!("(index {} {})", show(base), show(index)),
        ExprKind::Try(inner) => format!("(? {})", show(inner)),
        ExprKind::If { .. } => "(if)".to_string(),
        ExprKind::Match { arms, .. } => format!("(match {})", arms.len()),
        ExprKind::Block(b) => format!("(block {})", b.stmts.len()),
        ExprKind::Lambda { params, body, .. } => match &**body {
            FnBody::Expr(e) => format!("(fn {} {})", params.len(), show(e)),
            FnBody::Block(b) => format!("(fn {} block{})", params.len(), b.stmts.len()),
        },
        ExprKind::Error => "<error>".to_string(),
    }
}

fn list(items: &[Expr]) -> String {
    items.iter().map(show).collect::<Vec<_>>().join(" ")
}

fn expr(text: &str) -> String {
    let (e, errors) = parser::parse_expr(FileId(0), text);
    let messages: Vec<&str> = errors.iter().map(|d| d.message.as_str()).collect();
    assert!(messages.is_empty(), "{text}: {messages:?}");
    show(&e)
}

/// The statements of `fn main`, one string each.
fn statements(body: &str) -> Vec<String> {
    let text = format!("fn main() {{\n{body}\n}}\n");
    let parsed = parser::parse(FileId(0), &text);
    let messages: Vec<&str> = parsed.errors.iter().map(|d| d.message.as_str()).collect();
    assert!(messages.is_empty(), "{body}: {messages:?}");
    let ItemKind::Fn(f) = &parsed.module.items[0].kind else {
        panic!("not a function")
    };
    let Some(FnBody::Block(b)) = &f.body else {
        panic!("no block")
    };
    b.stmts
        .iter()
        .map(|s| match &s.kind {
            StmtKind::Expr(e) => show(e),
            StmtKind::Return(None) => "return".to_string(),
            StmtKind::Return(Some(e)) => format!("return {}", show(e)),
            StmtKind::Let { value, .. } => format!("let {}", show(value)),
            StmtKind::Assign { target, value, .. } => format!("{} = {}", show(target), show(value)),
            _ => "other".to_string(),
        })
        .collect()
}

fn messages(text: &str) -> Vec<String> {
    parser::parse(FileId(0), text)
        .errors
        .into_iter()
        .map(|d| d.message)
        .collect()
}

#[test]
fn arithmetic_precedence() {
    assert_eq!(expr("1 + 2 * 3"), "(+ 1 (* 2 3))");
    assert_eq!(expr("1 * 2 + 3"), "(+ (* 1 2) 3)");
    assert_eq!(expr("1 - 2 - 3"), "(- (- 1 2) 3)");
    assert_eq!(expr("8 / 4 / 2"), "(/ (/ 8 4) 2)");
    assert_eq!(expr("1 + 2 % 3 - 4"), "(- (+ 1 (% 2 3)) 4)");
    assert_eq!(expr("(1 + 2) * 3"), "(* (paren (+ 1 2)) 3)");
}

#[test]
fn bit_operators_sit_between_comparison_and_arithmetic() {
    assert_eq!(expr("a | b ^ c & d"), "(| a (^ b (& c d)))");
    assert_eq!(expr("a & b << c + d"), "(& a (<< b (+ c d)))");
    assert_eq!(expr("a << 1 | b >> 2"), "(| (<< a 1) (>> b 2))");
    assert_eq!(expr("a & 1 == 0"), "(== (& a 1) 0)");
    assert_eq!(expr("a | b < c"), "(< (| a b) c)");
}

#[test]
fn logic_precedence() {
    assert_eq!(expr("a or b and c"), "(or a (and b c))");
    assert_eq!(expr("a and b or c and d"), "(or (and a b) (and c d))");
    assert_eq!(expr("not a and b"), "(and (not a) b)");
    assert_eq!(expr("not a == b"), "(not (== a b))");
    assert_eq!(expr("not not a"), "(not (not a))");
    assert_eq!(expr("a < b and b < c"), "(and (< a b) (< b c))");
    assert_eq!(expr("a + 1 == b * 2 or c"), "(or (== (+ a 1) (* b 2)) c)");
}

#[test]
fn unary_and_postfix() {
    assert_eq!(expr("-a * b"), "(* (neg a) b)");
    assert_eq!(expr("-a.b"), "(neg (. a b))");
    assert_eq!(expr("- -a"), "(neg (neg a))");
    assert_eq!(expr("~a & b"), "(& (~ a) b)");
    assert_eq!(expr("-f(x)"), "(neg (call f x))");
    assert_eq!(expr("a.b(c)[d]?"), "(? (index (call (. a b) c) d))");
    assert_eq!(expr("a.b.c(1, 2).d"), "(. (call (. (. a b) c) 1 2) d)");
    assert_eq!(expr("f(x)(y)"), "(call (call f x) y)");
    assert_eq!(expr("pair.0.1"), "(. (. pair 0) 1)");
    assert_eq!(expr("f(x)? + 1"), "(+ (? (call f x)) 1)");
    assert_eq!(expr("a??"), "(? (? a))");
}

#[test]
fn literals_and_constructors() {
    assert_eq!(expr("[1, 2, 3]"), "(list 1 2 3)");
    assert_eq!(expr("[]"), "(list )");
    assert_eq!(expr("[:]"), "(map )");
    assert_eq!(expr("[\"a\": 1, \"b\": 2]"), "(map \"a\":1 \"b\":2)");
    assert_eq!(expr("(1, 2)"), "(tuple 1 2)");
    assert_eq!(expr("(1)"), "(paren 1)");
    assert_eq!(expr("()"), "()");
    assert_eq!(expr("Point(x: 1, y: 2)"), "(call Point x=1 y=2)");
    assert_eq!(expr("Shape.Circle(1.5)"), "(call (. Shape Circle) 1.5)");
    assert_eq!(expr("Stack[Int].new()"), "(call (. Stack[1] new))");
    assert_eq!(expr("0xff + 0b101 + 'a'"), "(+ (+ 255 5) #97)");
    assert_eq!(expr("1.5e3"), "1500.0");
    assert_eq!(expr("9223372036854775807"), "9223372036854775807");
}

#[test]
fn strings_and_interpolation() {
    assert_eq!(expr("\"plain\""), "\"plain\"");
    assert_eq!(expr("\"a{b + 1}c\""), "\"a{(+ b 1)}c\"");
    assert_eq!(expr("\"{f(\"x\")}\""), "\"{(call f \"x\")}\"");
    assert_eq!(
        expr("\"tab\\there \\{not} \\\"quoted\\\"\""),
        "\"tab\there {not} \"quoted\"\""
    );
    assert_eq!(expr("\"{a}{b}\""), "\"{a}{b}\"");
}

#[test]
fn lambdas_take_the_rest_of_the_expression() {
    assert_eq!(expr("fn(x) => x + 1"), "(fn 1 (+ x 1))");
    assert_eq!(
        expr("xs.map(fn(x) => x * 2)"),
        "(call (. xs map) (fn 1 (* x 2)))"
    );
    assert_eq!(expr("fn() => fn() => 1"), "(fn 0 (fn 0 1))");
    assert_eq!(expr("fn(a: Int, b: Int) -> Int => a + b"), "(fn 2 (+ a b))");
    assert_eq!(expr("fn(x) { x }"), "(fn 1 block1)");
}

#[test]
fn a_line_break_ends_a_statement() {
    assert_eq!(statements("a\nb"), ["a", "b"]);
    assert_eq!(statements("f(x)\n(y)"), ["(call f x)", "(paren y)"]);
    assert_eq!(statements("a\n[b]"), ["a", "(list b)"]);
    assert_eq!(statements("a\n-b"), ["a", "(neg b)"]);
    assert_eq!(statements("return\nx"), ["return", "x"]);
    assert_eq!(statements("return x"), ["return x"]);
}

#[test]
fn a_line_break_inside_an_unfinished_expression_does_not() {
    // After a token that cannot end an expression.
    assert_eq!(statements("let x = 1 +\n  2"), ["let (+ 1 2)"]);
    assert_eq!(statements("let x =\n  1"), ["let 1"]);
    assert_eq!(statements("a -\n  b"), ["(- a b)"]);
    assert_eq!(statements("x = a and\n  b"), ["x = (and a b)"]);
    // Before a token that cannot start a statement.
    assert_eq!(statements("a\n  + b"), ["(+ a b)"]);
    assert_eq!(
        statements("a\n  .b()\n  .c()"),
        ["(call (. (call (. a b)) c))"]
    );
    assert_eq!(statements("a\n  and b\n  or c"), ["(or (and a b) c)"]);
    assert_eq!(statements("f()\n  ?"), ["(? (call f))"]);
    // Inside parentheses and square brackets.
    assert_eq!(statements("f(\n  a,\n  b\n)"), ["(call f a b)"]);
    assert_eq!(statements("[\n  a,\n  b,\n]"), ["(list a b)"]);
    assert_eq!(statements("(a\n  - b)"), ["(paren (- a b))"]);
}

#[test]
fn a_block_inside_parentheses_has_statements_again() {
    let got = statements("f(fn(x) {\n  a\n  -b\n})");
    assert_eq!(got, ["(call f (fn 1 block2))"]);
}

#[test]
fn comparison_chains_are_rejected() {
    assert_eq!(
        messages("fn f() { a < b < c }"),
        ["comparisons cannot be chained"]
    );
    assert_eq!(
        messages("fn f() { a == b != c }"),
        ["comparisons cannot be chained"]
    );
    assert!(messages("fn f() { (a < b) == c }").is_empty());
}

#[test]
fn items_are_parsed_in_order() {
    let text = "\
use std.json
use util.{Text, split}

pub struct Point[T] { pub x: T, var y: T }
enum Shape { Circle(Float), Rect(w: Float, h: Float), Empty }
pub let limit: Int = 10
fn Point[T].get(self) -> T => self.x
pub fn main(w: World) {}
test \"adds\" { assert 1 + 1 == 2 }
";
    let parsed = parser::parse(FileId(0), text);
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
    let kinds: Vec<&str> = parsed
        .module
        .items
        .iter()
        .map(|i| match &i.kind {
            ItemKind::Use(_) => "use",
            ItemKind::Fn(_) => "fn",
            ItemKind::Struct(_) => "struct",
            ItemKind::Enum(_) => "enum",
            ItemKind::Const(_) => "let",
            ItemKind::Test(_) => "test",
        })
        .collect();
    assert_eq!(
        kinds,
        ["use", "use", "struct", "enum", "let", "fn", "fn", "test"]
    );

    let ItemKind::Struct(s) = &parsed.module.items[2].kind else {
        panic!()
    };
    assert!(s.public && s.fields.len() == 2 && s.fields[1].mutable && !s.fields[1].public);
    let ItemKind::Enum(e) = &parsed.module.items[3].kind else {
        panic!()
    };
    assert_eq!(e.variants.len(), 3);
    assert_eq!(
        e.variants[1].fields[0]
            .name
            .as_ref()
            .map(|n| n.name.as_str()),
        Some("w")
    );
    let ItemKind::Fn(f) = &parsed.module.items[5].kind else {
        panic!()
    };
    assert_eq!(
        f.owner.as_ref().map(|o| o.name.name.as_str()),
        Some("Point")
    );
    assert_eq!(f.params[0].name.name, "self");
}

/// One mistake must not hide the others, and must not hide the code after
/// it either: every function after a broken one is still in the tree.
#[test]
fn recovery_keeps_the_rest_of_the_file() {
    let text = "\
fn first() {
  let x = (1 +
}

fn second(a: int) -> Int {
  a +* 2
}

fn third() {
  let ok = 1
}
";
    let parsed = parser::parse(FileId(0), text);
    let names: Vec<&str> = parsed
        .module
        .items
        .iter()
        .filter_map(|i| match &i.kind {
            ItemKind::Fn(f) => Some(f.name.name.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(names, ["first", "second", "third"]);
    assert_eq!(
        parsed.errors.len(),
        3,
        "{:?}",
        parsed.errors.iter().map(|d| &d.message).collect::<Vec<_>>()
    );
    // The errors are on three different lines, in the two broken functions.
    let mut lines: Vec<usize> = parsed
        .errors
        .iter()
        .map(|d| text[..d.span.lo as usize].matches('\n').count() + 1)
        .collect();
    lines.sort_unstable();
    assert_eq!(lines, [2, 5, 6]);
}

#[test]
fn an_error_inside_a_statement_does_not_spread() {
    let text = "fn f() {\n  let a = )\n  let b = 2\n  g(,)\n  let c = 3\n}\n";
    let parsed = parser::parse(FileId(0), text);
    assert_eq!(
        parsed.errors.len(),
        2,
        "{:?}",
        parsed.errors.iter().map(|d| &d.message).collect::<Vec<_>>()
    );
    let ItemKind::Fn(f) = &parsed.module.items[0].kind else {
        panic!()
    };
    let Some(FnBody::Block(b)) = &f.body else {
        panic!()
    };
    assert_eq!(b.stmts.len(), 4);
}

#[test]
fn every_node_gets_its_own_id() {
    let parsed = parser::parse(
        FileId(0),
        "fn f(a: Int) -> Int {\n  let b = a + 1\n  b * 2\n}\n",
    );
    assert!(parsed.errors.is_empty());
    assert!(parsed.module.node_count >= 6);
}

#[test]
fn raw_strings_are_strings_without_escapes() {
    assert_eq!(expr(r#"`a\n{b}` + "c""#), r#"(+ "a\n{b}" "c")"#);
    assert_eq!(expr("`x\ny`"), "\"x\ny\"");
    assert_eq!(expr("``"), "\"\"");
}
