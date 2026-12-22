//! The syntax tree produced by the parser.
//!
//! The tree stays close to the source: parentheses are kept, literals keep
//! their spans, and nothing is resolved. The formatter prints it back, the
//! checker turns it into HIR.

use crate::lexer::Comment;
use crate::source::{FileId, Span};

/// Identifies an expression or pattern within one module. Spans and ids print
/// as `_` in debug output (see [`Span`]).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct NodeId(pub u32);

impl std::fmt::Debug for NodeId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("_")
    }
}

#[derive(Clone, Debug)]
pub struct Module {
    pub file: FileId,
    pub items: Vec<Item>,
    pub comments: Vec<Comment>,
    /// Number of node ids handed out; ids are `0..node_count`.
    pub node_count: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Ident {
    pub name: String,
    pub span: Span,
}

impl Ident {
    pub fn is_upper(&self) -> bool {
        self.name.starts_with(|c: char| c.is_ascii_uppercase())
    }
}

#[derive(Clone, Debug)]
pub struct Item {
    pub kind: ItemKind,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum ItemKind {
    Use(UseDecl),
    Fn(FnDecl),
    Struct(StructDecl),
    Enum(EnumDecl),
    Const(ConstDecl),
    Test(TestDecl),
}

#[derive(Clone, Debug)]
pub struct UseDecl {
    pub path: Vec<Ident>,
    /// The names in `use path.{a, B}`, if that form was used.
    pub names: Option<Vec<Ident>>,
}

#[derive(Clone, Debug)]
pub struct FnDecl {
    pub public: bool,
    /// `Type[T].` before the name of a method or associated function.
    pub owner: Option<Owner>,
    pub name: Ident,
    pub type_params: Vec<Ident>,
    pub params: Vec<Param>,
    /// The parameter list, from `(` to `)`.
    pub params_span: Span,
    pub ret: Option<TypeExpr>,
    /// `None` for an intrinsic declared in the standard library.
    pub body: Option<FnBody>,
}

#[derive(Clone, Debug)]
pub struct Owner {
    pub name: Ident,
    pub type_params: Vec<Ident>,
}

#[derive(Clone, Debug)]
pub enum FnBody {
    Block(Block),
    /// `=> expr`
    Expr(Box<Expr>),
}

#[derive(Clone, Debug)]
pub struct Param {
    pub name: Ident,
    /// Missing for `self` and for lambda parameters whose type is inferred.
    pub ty: Option<TypeExpr>,
}

#[derive(Clone, Debug)]
pub struct StructDecl {
    pub public: bool,
    pub name: Ident,
    pub type_params: Vec<Ident>,
    pub fields: Vec<FieldDecl>,
    /// Position of the closing brace.
    pub close: Span,
}

#[derive(Clone, Debug)]
pub struct FieldDecl {
    pub public: bool,
    pub mutable: bool,
    pub name: Ident,
    pub ty: TypeExpr,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct EnumDecl {
    pub public: bool,
    pub name: Ident,
    pub type_params: Vec<Ident>,
    pub variants: Vec<VariantDecl>,
    pub close: Span,
}

#[derive(Clone, Debug)]
pub struct VariantDecl {
    pub name: Ident,
    pub fields: Vec<VariantField>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct VariantField {
    pub name: Option<Ident>,
    pub ty: TypeExpr,
}

#[derive(Clone, Debug)]
pub struct ConstDecl {
    pub public: bool,
    pub name: Ident,
    pub ty: Option<TypeExpr>,
    pub value: Expr,
}

#[derive(Clone, Debug)]
pub struct TestDecl {
    /// The description as written between the quotes.
    pub raw_name: String,
    pub name: String,
    pub name_span: Span,
    pub body: Block,
}

#[derive(Clone, Debug)]
pub struct TypeExpr {
    pub kind: TypeKind,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum TypeKind {
    /// `module.Name[Args]`
    Named {
        path: Vec<Ident>,
        name: Ident,
        args: Vec<TypeExpr>,
    },
    /// `(A, B)`; the empty tuple is the unit type.
    Tuple(Vec<TypeExpr>),
    Fn {
        params: Vec<TypeExpr>,
        ret: Option<Box<TypeExpr>>,
    },
    /// `T?`
    Option(Box<TypeExpr>),
    Error,
}

#[derive(Clone, Debug)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    /// From `{` to `}` inclusive.
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct Stmt {
    pub kind: StmtKind,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum StmtKind {
    Let {
        pat: Pattern,
        ty: Option<TypeExpr>,
        value: Expr,
        else_block: Option<Block>,
    },
    Var {
        name: Ident,
        ty: Option<TypeExpr>,
        value: Expr,
    },
    /// `target = value` or `target op= value`
    Assign {
        target: Expr,
        op: Option<BinOp>,
        value: Expr,
    },
    While {
        cond: Cond,
        body: Block,
    },
    For {
        pat: Pattern,
        iter: Expr,
        range: Option<RangeEnd>,
        body: Block,
    },
    Break,
    Continue,
    Return(Option<Expr>),
    Assert {
        cond: Expr,
        message: Option<Expr>,
    },
    Expr(Expr),
    Error,
}

/// The `..end` or `..=end` part of a `for` over a range.
#[derive(Clone, Debug)]
pub struct RangeEnd {
    pub inclusive: bool,
    pub end: Expr,
}

#[derive(Clone, Debug)]
pub enum Cond {
    Expr(Expr),
    /// `let pattern = value`
    Let {
        pat: Pattern,
        value: Expr,
    },
}

#[derive(Clone, Debug)]
pub struct Expr {
    pub id: NodeId,
    pub kind: ExprKind,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum ExprKind {
    Int(u64),
    Float(f64),
    Char(u32),
    Bool(bool),
    Str(Vec<StrPiece>),
    /// A lower-case name.
    Name(String),
    /// An upper-case name, optionally with type arguments: `Stack[Int]`.
    TypeName {
        name: String,
        args: Vec<TypeExpr>,
    },
    Unit,
    Paren(Box<Expr>),
    Tuple(Vec<Expr>),
    List {
        items: Vec<Expr>,
    },
    Map {
        entries: Vec<(Expr, Expr)>,
    },
    Unary {
        op: UnOp,
        expr: Box<Expr>,
    },
    Binary {
        op: BinOp,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
    },
    /// `base.name`, where the name may be lower- or upper-case.
    Field {
        base: Box<Expr>,
        name: Ident,
    },
    /// `base.0`
    TupleField {
        base: Box<Expr>,
        index: u32,
        index_span: Span,
    },
    Call {
        callee: Box<Expr>,
        args: Vec<Arg>,
    },
    Index {
        base: Box<Expr>,
        index: Box<Expr>,
    },
    /// `expr?`
    Try(Box<Expr>),
    If {
        cond: Box<Cond>,
        then: Block,
        else_: Option<Box<Expr>>,
    },
    Match {
        scrutinee: Box<Expr>,
        arms: Vec<Arm>,
        close: Span,
    },
    /// A block in expression position: a match arm body or an `else` branch.
    Block(Block),
    Lambda {
        params: Vec<Param>,
        params_span: Span,
        ret: Option<TypeExpr>,
        body: Box<FnBody>,
    },
    Error,
}

#[derive(Clone, Debug)]
pub enum StrPiece {
    Lit {
        raw: String,
        value: Vec<u8>,
    },
    Expr(Expr),
    /// A raw string, which is always the only piece.
    Raw(String),
}

#[derive(Clone, Debug)]
pub struct Arg {
    pub name: Option<Ident>,
    pub value: Expr,
}

#[derive(Clone, Debug)]
pub struct Arm {
    pub pat: Pattern,
    pub guard: Option<Expr>,
    pub body: Expr,
    pub span: Span,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnOp {
    Neg,
    BitNot,
    Not,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BinOp {
    Or,
    And,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    BitOr,
    BitXor,
    BitAnd,
    Shl,
    Shr,
    Add,
    Sub,
    Mul,
    Div,
    Rem,
}

impl BinOp {
    pub fn symbol(self) -> &'static str {
        match self {
            BinOp::Or => "or",
            BinOp::And => "and",
            BinOp::Eq => "==",
            BinOp::Ne => "!=",
            BinOp::Lt => "<",
            BinOp::Le => "<=",
            BinOp::Gt => ">",
            BinOp::Ge => ">=",
            BinOp::BitOr => "|",
            BinOp::BitXor => "^",
            BinOp::BitAnd => "&",
            BinOp::Shl => "<<",
            BinOp::Shr => ">>",
            BinOp::Add => "+",
            BinOp::Sub => "-",
            BinOp::Mul => "*",
            BinOp::Div => "/",
            BinOp::Rem => "%",
        }
    }

    /// Binding strength; higher binds tighter. Operators with the same value
    /// form one left-associative chain.
    pub fn precedence(self) -> u8 {
        match self {
            BinOp::Or => 1,
            BinOp::And => 2,
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => 4,
            BinOp::BitOr => 5,
            BinOp::BitXor => 6,
            BinOp::BitAnd => 7,
            BinOp::Shl | BinOp::Shr => 8,
            BinOp::Add | BinOp::Sub => 9,
            BinOp::Mul | BinOp::Div | BinOp::Rem => 10,
        }
    }

    pub fn is_comparison(self) -> bool {
        self.precedence() == 4
    }
}

#[derive(Clone, Debug)]
pub struct Pattern {
    pub id: NodeId,
    pub kind: PatKind,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum PatKind {
    Wildcard,
    Bind(String),
    Int {
        negative: bool,
        value: u64,
    },
    Char(u32),
    Str {
        raw: String,
        value: Vec<u8>,
    },
    Bool(bool),
    /// `module.Enum.Variant(args)`; `qualifier` holds everything before the
    /// variant name. `args` is `None` when no parentheses were written.
    Variant {
        qualifier: Vec<Ident>,
        name: Ident,
        args: Option<Vec<Pattern>>,
    },
    Tuple(Vec<Pattern>),
    Or(Vec<Pattern>),
    Error,
}
