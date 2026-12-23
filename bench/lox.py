"""A tree-walking interpreter for Lox, the language of the book "Crafting
Interpreters" by Robert Nystrom.

    python3 bench/lox.py script.lox

This is apps/lox/ in Python, part for part: a scanner, a parser by recursive
descent, a resolver that finds where every variable lives, and an interpreter
that walks the tree. It prints what that one prints and fails as that one
fails. Exit status: 0, 65 if the script has syntax errors, 70 if it stopped
with a runtime error, 64 for wrong usage and 66 if the file cannot be read.
"""

import errno
import math
import os
import signal
import sys
import threading
import time
from dataclasses import dataclass
from decimal import Decimal

# ---- Scanner: source text to tokens ----

# The kind of a token is a string: for punctuation and keywords the token
# itself ("(", "<=", "while"), and one of these four for the rest.
IDENTIFIER = "identifier"
STRING = "string"
NUMBER = "number"
EOF = "eof"

KEYWORDS = {
    "and", "class", "else", "false", "for", "fun", "if", "nil",
    "or", "print", "return", "super", "this", "true", "var", "while",
}


class Token:
    __slots__ = ("kind", "text", "line")

    def __init__(self, kind, text, line):
        self.kind = kind
        # The token as written; a string keeps its quotes.
        self.text = text
        self.line = line


def is_digit(c):
    return "0" <= c <= "9"


def is_alpha(c):
    return "a" <= c <= "z" or "A" <= c <= "Z" or c == "_"


class Scanner:
    def __init__(self, source, errors):
        self.source = source
        self.tokens = []
        self.errors = errors
        self.start = 0
        self.at = 0
        self.line = 1

    def add(self, kind):
        self.tokens.append(Token(kind, self.source[self.start : self.at], self.line))

    def peek(self):
        """The character at the position, or "" at the end."""
        return self.source[self.at : self.at + 1]

    def peek_next(self):
        return self.source[self.at + 1 : self.at + 2]

    def take(self, c):
        if self.peek() == c:
            self.at += 1
            return True
        return False

    def token(self):
        c = self.source[self.at]
        self.at += 1
        if c in "(){},.-+;*":
            self.add(c)
        elif c in "!=<>":
            self.add(c + "=" if self.take("=") else c)
        elif c == "/":
            if self.take("/"):
                # A comment runs to the end of the line.
                while self.at < len(self.source) and self.peek() != "\n":
                    self.at += 1
            else:
                self.add(c)
        elif c in " \r\t":
            pass
        elif c == "\n":
            self.line += 1
        elif c == '"':
            self.string()
        elif is_digit(c):
            self.number()
        elif is_alpha(c):
            self.identifier()
        else:
            self.errors.append(f"[line {self.line}] Error: Unexpected character.")

    def string(self):
        while self.at < len(self.source) and self.peek() != '"':
            if self.peek() == "\n":
                self.line += 1
            self.at += 1
        if self.at >= len(self.source):
            self.errors.append(f"[line {self.line}] Error: Unterminated string.")
            return
        self.at += 1
        self.add(STRING)

    def number(self):
        while is_digit(self.peek()):
            self.at += 1
        # A fraction needs a digit after the dot: `1.` is a number and a dot.
        if self.peek() == "." and is_digit(self.peek_next()):
            self.at += 1
            while is_digit(self.peek()):
                self.at += 1
        self.add(NUMBER)

    def identifier(self):
        while is_alpha(self.peek()) or is_digit(self.peek()):
            self.at += 1
        word = self.source[self.start : self.at]
        self.add(word if word in KEYWORDS else IDENTIFIER)


def scan(source, errors):
    """The tokens of a program, ending with EOF. What cannot be a token is
    reported in `errors` and left out."""
    s = Scanner(source, errors)
    while s.at < len(source):
        s.start = s.at
        s.token()
    s.tokens.append(Token(EOF, "", s.line))
    return s.tokens


# ---- The syntax tree ----


class Expr:
    __slots__ = ()


class Stmt:
    __slots__ = ()


@dataclass(slots=True)
class Literal(Expr):
    """nil, true or false, a number or a string: the value itself."""

    value: object


@dataclass(slots=True)
class Variable(Expr):
    """A use of a variable. The number names this use: the resolver records
    under it how many scopes away the variable is."""

    name: Token
    id: int


@dataclass(slots=True)
class Assign(Expr):
    name: Token
    value: Expr
    id: int


@dataclass(slots=True)
class Unary(Expr):
    op: Token
    right: Expr


@dataclass(slots=True)
class Binary(Expr):
    left: Expr
    op: Token
    right: Expr


@dataclass(slots=True)
class Logical(Expr):
    left: Expr
    op: Token
    right: Expr


@dataclass(slots=True)
class Grouping(Expr):
    inner: Expr


@dataclass(slots=True)
class Call(Expr):
    callee: Expr
    paren: Token  # the closing parenthesis, for error messages
    arguments: list


@dataclass(slots=True)
class Get(Expr):
    object: Expr
    name: Token


@dataclass(slots=True)
class Set(Expr):
    object: Expr
    name: Token
    value: Expr


@dataclass(slots=True)
class This(Expr):
    keyword: Token
    id: int


@dataclass(slots=True)
class Super(Expr):
    """`super.method`: the keyword, the method name."""

    keyword: Token
    method: Token
    id: int


@dataclass(slots=True)
class FunDecl:
    name: Token
    params: list
    body: list


@dataclass(slots=True)
class ExprStmt(Stmt):
    expr: Expr


@dataclass(slots=True)
class PrintStmt(Stmt):
    expr: Expr


@dataclass(slots=True)
class VarStmt(Stmt):
    name: Token
    initializer: Expr | None


@dataclass(slots=True)
class Block(Stmt):
    statements: list


@dataclass(slots=True)
class IfStmt(Stmt):
    condition: Expr
    then: Stmt
    otherwise: Stmt | None


@dataclass(slots=True)
class WhileStmt(Stmt):
    condition: Expr
    body: Stmt


@dataclass(slots=True)
class FunStmt(Stmt):
    decl: FunDecl


@dataclass(slots=True)
class ReturnStmt(Stmt):
    keyword: Token  # for error messages
    value: Expr | None


@dataclass(slots=True)
class ClassStmt(Stmt):
    name: Token
    superclass: Variable | None
    methods: list


# ---- Parser: tokens to a syntax tree, by recursive descent ----


class SyntaxMistake(Exception):
    """A syntax error that ends the statement it is in; its text is the
    finished message."""


class Parser:
    def __init__(self, tokens, errors):
        self.tokens = tokens
        self.errors = errors
        self.at = 0
        self.ids = 0

    def peek(self):
        return self.tokens[self.at]

    def previous(self):
        return self.tokens[self.at - 1]

    def at_end(self):
        return self.peek().kind == EOF

    def check(self, kind):
        return self.peek().kind == kind

    def advance(self):
        if not self.at_end():
            self.at += 1
        return self.previous()

    def take(self, *kinds):
        if self.peek().kind in kinds:
            self.at += 1
            return True
        return False

    def id(self):
        self.ids += 1
        return self.ids

    def error_at(self, token, message):
        if token.kind == EOF:
            return f"[line {token.line}] Error at end: {message}"
        return f"[line {token.line}] Error at '{token.text}': {message}"

    def expect(self, kind, message):
        if self.check(kind):
            return self.advance()
        raise SyntaxMistake(self.error_at(self.peek(), message))

    def synchronize(self):
        """Skips to where the next statement probably starts."""
        self.advance()
        while not self.at_end():
            if self.previous().kind == ";":
                return
            if self.peek().kind in ("class", "fun", "var", "for", "if", "while", "print", "return"):
                return
            self.advance()

    # Declarations and statements

    def declarations(self, statements, closing):
        """Adds declarations to the list up to a token of the closing kind.
        After a syntax error the parser skips to the next statement and goes
        on, so that one run reports every error."""
        while not self.check(closing) and not self.at_end():
            try:
                statements.append(self.declaration())
            except SyntaxMistake as mistake:
                self.errors.append(str(mistake))
                self.synchronize()
        return statements

    def declaration(self):
        if self.take("class"):
            return self.class_declaration()
        if self.take("fun"):
            return FunStmt(self.function("function"))
        if self.take("var"):
            return self.var_declaration()
        return self.statement()

    def class_declaration(self):
        name = self.expect(IDENTIFIER, "Expect class name.")
        superclass = None
        if self.take("<"):
            parent = self.expect(IDENTIFIER, "Expect superclass name.")
            superclass = Variable(parent, self.id())
        self.expect("{", "Expect '{' before class body.")
        methods = []
        while not self.check("}") and not self.at_end():
            methods.append(self.function("method"))
        self.expect("}", "Expect '}' after class body.")
        return ClassStmt(name, superclass, methods)

    def function(self, kind):
        name = self.expect(IDENTIFIER, f"Expect {kind} name.")
        self.expect("(", f"Expect '(' after {kind} name.")
        params = []
        if not self.check(")"):
            while True:
                if len(params) >= 255:
                    message = "Can't have more than 255 parameters."
                    self.errors.append(self.error_at(self.peek(), message))
                params.append(self.expect(IDENTIFIER, "Expect parameter name."))
                if not self.take(","):
                    break
        self.expect(")", "Expect ')' after parameters.")
        self.expect("{", f"Expect '{{' before {kind} body.")
        return FunDecl(name, params, self.block())

    def var_declaration(self):
        name = self.expect(IDENTIFIER, "Expect variable name.")
        initializer = None
        if self.take("="):
            initializer = self.expression()
        self.expect(";", "Expect ';' after variable declaration.")
        return VarStmt(name, initializer)

    def statement(self):
        if self.take("for"):
            return self.for_statement()
        if self.take("if"):
            return self.if_statement()
        if self.take("print"):
            value = self.expression()
            self.expect(";", "Expect ';' after value.")
            return PrintStmt(value)
        if self.take("return"):
            return self.return_statement()
        if self.take("while"):
            self.expect("(", "Expect '(' after 'while'.")
            condition = self.expression()
            self.expect(")", "Expect ')' after condition.")
            return WhileStmt(condition, self.statement())
        if self.take("{"):
            return Block(self.block())
        expr = self.expression()
        self.expect(";", "Expect ';' after expression.")
        return ExprStmt(expr)

    def for_statement(self):
        """`for` is written in terms of `while`:
        for (init; cond; step) body   becomes   { init; while (cond) { body; step; } }"""
        self.expect("(", "Expect '(' after 'for'.")
        initializer = None
        if self.take(";"):
            pass
        elif self.take("var"):
            initializer = self.var_declaration()
        else:
            expr = self.expression()
            self.expect(";", "Expect ';' after expression.")
            initializer = ExprStmt(expr)
        condition = Literal(True)
        if not self.check(";"):
            condition = self.expression()
        self.expect(";", "Expect ';' after loop condition.")
        increment = None
        if not self.check(")"):
            increment = self.expression()
        self.expect(")", "Expect ')' after for clauses.")
        body = self.statement()
        if increment is not None:
            body = Block([body, ExprStmt(increment)])
        body = WhileStmt(condition, body)
        if initializer is not None:
            body = Block([initializer, body])
        return body

    def if_statement(self):
        self.expect("(", "Expect '(' after 'if'.")
        condition = self.expression()
        self.expect(")", "Expect ')' after if condition.")
        then = self.statement()
        otherwise = None
        if self.take("else"):
            otherwise = self.statement()
        return IfStmt(condition, then, otherwise)

    def return_statement(self):
        keyword = self.previous()
        value = None
        if not self.check(";"):
            value = self.expression()
        self.expect(";", "Expect ';' after return value.")
        return ReturnStmt(keyword, value)

    def block(self):
        # An error inside a block is reported and the block goes on.
        statements = self.declarations([], "}")
        self.expect("}", "Expect '}' after block.")
        return statements

    # Expressions, loosest binding first

    def expression(self):
        return self.assignment()

    def assignment(self):
        expr = self.logic_or()
        if self.take("="):
            equals = self.previous()
            value = self.assignment()
            if isinstance(expr, Variable):
                return Assign(expr.name, value, self.id())
            if isinstance(expr, Get):
                return Set(expr.object, expr.name, value)
            # Reported, but not a reason to skip anything.
            self.errors.append(self.error_at(equals, "Invalid assignment target."))
        return expr

    def logic_or(self):
        expr = self.logic_and()
        while self.take("or"):
            op = self.previous()
            expr = Logical(expr, op, self.logic_and())
        return expr

    def logic_and(self):
        expr = self.equality()
        while self.take("and"):
            op = self.previous()
            expr = Logical(expr, op, self.equality())
        return expr

    def equality(self):
        expr = self.comparison()
        while self.take("!=", "=="):
            op = self.previous()
            expr = Binary(expr, op, self.comparison())
        return expr

    def comparison(self):
        expr = self.term()
        while self.take(">", ">=", "<", "<="):
            op = self.previous()
            expr = Binary(expr, op, self.term())
        return expr

    def term(self):
        expr = self.factor()
        while self.take("-", "+"):
            op = self.previous()
            expr = Binary(expr, op, self.factor())
        return expr

    def factor(self):
        expr = self.unary()
        while self.take("/", "*"):
            op = self.previous()
            expr = Binary(expr, op, self.unary())
        return expr

    def unary(self):
        if self.take("!", "-"):
            op = self.previous()
            return Unary(op, self.unary())
        return self.call()

    def call(self):
        expr = self.primary()
        while True:
            if self.take("("):
                expr = self.finish_call(expr)
            elif self.take("."):
                name = self.expect(IDENTIFIER, "Expect property name after '.'.")
                expr = Get(expr, name)
            else:
                return expr

    def finish_call(self, callee):
        arguments = []
        if not self.check(")"):
            while True:
                if len(arguments) >= 255:
                    message = "Can't have more than 255 arguments."
                    self.errors.append(self.error_at(self.peek(), message))
                arguments.append(self.expression())
                if not self.take(","):
                    break
        paren = self.expect(")", "Expect ')' after arguments.")
        return Call(callee, paren, arguments)

    def primary(self):
        token = self.peek()
        kind = token.kind
        if kind not in ("false", "true", "nil", NUMBER, STRING, "super", "this", IDENTIFIER, "("):
            raise SyntaxMistake(self.error_at(token, "Expect expression."))
        self.at += 1
        if kind == "false":
            return Literal(False)
        if kind == "true":
            return Literal(True)
        if kind == "nil":
            return Literal(None)
        if kind == NUMBER:
            return Literal(float(token.text))
        if kind == STRING:
            return Literal(token.text[1:-1])
        if kind == "super":
            self.expect(".", "Expect '.' after 'super'.")
            method = self.expect(IDENTIFIER, "Expect superclass method name.")
            return Super(token, method, self.id())
        if kind == "this":
            return This(token, self.id())
        if kind == IDENTIFIER:
            return Variable(token, self.id())
        expr = self.expression()
        self.expect(")", "Expect ')' after expression.")
        return Grouping(expr)


def parse(tokens, errors):
    """The statements of a program."""
    return Parser(tokens, errors).declarations([], EOF)


# ---- Resolver ----
#
# What can be known before a program runs: for every use of a local
# variable, where the variable lives; and the mistakes that need no running
# to find.


class Places:
    """Indexed by the number of a use (see `Variable`)."""

    def __init__(self):
        # How many scopes out from the use the variable lives; -1 for a
        # global, which is looked up by name when the program runs.
        self.depth = []
        # Which variable of that scope it is, counted in order of declaration.
        self.slot = []


class Scope:
    def __init__(self, names):
        self.names = names
        # The variable whose initializer is being looked at, or "".
        self.declaring = ""


class Resolver:
    def __init__(self, errors):
        self.scopes = []
        self.places = Places()
        self.errors = errors
        self.in_fun = None  # or "function", "method", "init"
        self.in_class = None  # or "class", "subclass"

    def error(self, token, message):
        self.errors.append(f"[line {token.line}] Error at '{token.text}': {message}")

    def begin(self):
        self.scopes.append(Scope({}))

    def begin_with(self, name):
        """A scope that holds one variable the program did not write: `this`
        or `super`."""
        self.scopes.append(Scope({name: 0}))

    def end(self):
        self.scopes.pop()

    def declare(self, name):
        if not self.scopes:
            return
        scope = self.scopes[-1]
        if name.text in scope.names:
            self.error(name, "Already a variable with this name in this scope.")
            return
        scope.names[name.text] = len(scope.names)
        scope.declaring = name.text

    def define(self):
        if self.scopes:
            self.scopes[-1].declaring = ""

    def not_declaring(self, name):
        """A local variable has no place before its initializer has run, so
        there it can be neither read nor assigned. (An initializer is an
        expression and opens no scope: the variable being declared is in the
        innermost one.)"""
        if self.scopes and self.scopes[-1].declaring == name.text:
            self.error(name, "Can't read local variable in its own initializer.")

    def place(self, name, id):
        """Records where the variable of use `id` lives."""
        places = self.places
        while len(places.depth) <= id:
            places.depth.append(-1)
            places.slot.append(0)
        for depth, scope in enumerate(reversed(self.scopes)):
            slot = scope.names.get(name.text)
            if slot is not None:
                places.depth[id] = depth
                places.slot[id] = slot
                return

    def stmts(self, statements):
        for statement in statements:
            self.stmt(statement)

    def stmt(self, stmt):
        match stmt:
            case ExprStmt(e) | PrintStmt(e):
                self.expr(e)
            case VarStmt(name, initializer):
                self.declare(name)
                if initializer is not None:
                    self.expr(initializer)
                self.define()
            case Block(statements):
                self.begin()
                self.stmts(statements)
                self.end()
            case IfStmt(condition, then, otherwise):
                self.expr(condition)
                self.stmt(then)
                if otherwise is not None:
                    self.stmt(otherwise)
            case WhileStmt(condition, body):
                self.expr(condition)
                self.stmt(body)
            case FunStmt(decl):
                # Defined before its body, so that it can call itself.
                self.declare(decl.name)
                self.define()
                self.function(decl, "function")
            case ReturnStmt(keyword, value):
                if self.in_fun is None:
                    self.error(keyword, "Can't return from top-level code.")
                if value is not None:
                    if self.in_fun == "init":
                        self.error(keyword, "Can't return a value from an initializer.")
                    self.expr(value)
            case ClassStmt(name, superclass, methods):
                enclosing = self.in_class
                self.in_class = "class"
                self.declare(name)
                self.define()
                if superclass is not None:
                    if superclass.name.text == name.text:
                        self.error(superclass.name, "A class can't inherit from itself.")
                    self.in_class = "subclass"
                    self.expr(superclass)
                    self.begin_with("super")
                self.begin_with("this")
                for method in methods:
                    self.function(method, "init" if method.name.text == "init" else "method")
                self.end()
                if superclass is not None:
                    self.end()
                self.in_class = enclosing

    def function(self, decl, kind):
        """Parameters and body share one scope."""
        enclosing = self.in_fun
        self.in_fun = kind
        self.begin()
        for param in decl.params:
            self.declare(param)
            self.define()
        self.stmts(decl.body)
        self.end()
        self.in_fun = enclosing

    def expr(self, expr):
        match expr:
            case Literal():
                pass
            case Variable(name, id):
                self.not_declaring(name)
                self.place(name, id)
            case Assign(name, value, id):
                self.not_declaring(name)
                self.expr(value)
                self.place(name, id)
            case Unary(_, right):
                self.expr(right)
            case Binary(left, _, right) | Logical(left, _, right):
                self.expr(left)
                self.expr(right)
            case Grouping(inner):
                self.expr(inner)
            case Call(callee, _, arguments):
                self.expr(callee)
                for argument in arguments:
                    self.expr(argument)
            case Get(object, _):
                self.expr(object)
            case Set(object, _, value):
                self.expr(value)
                self.expr(object)
            case This(keyword, id):
                if self.in_class is None:
                    self.error(keyword, "Can't use 'this' outside of a class.")
                    return
                self.place(keyword, id)
            case Super(keyword, _, id):
                if self.in_class is None:
                    self.error(keyword, "Can't use 'super' outside of a class.")
                elif self.in_class == "class":
                    self.error(keyword, "Can't use 'super' in a class with no superclass.")
                self.place(keyword, id)


def resolve(program, errors):
    r = Resolver(errors)
    r.stmts(program)
    return r.places


# ---- Interpreter: runs a resolved syntax tree ----
#
# A Lox value is a Python value: None for nil, a bool, a float, a str, or
# one of `Function`, `Native`, `Class`, `Instance`.


class Env:
    """The variables of one scope, in order of declaration. The outermost
    environment stays empty: globals are kept by name."""

    __slots__ = ("values", "parent")

    def __init__(self, values, parent):
        self.values = values
        self.parent = parent

    def out(self, depth):
        env = self
        for _ in range(depth):
            env = env.parent
        return env


class Function:
    __slots__ = ("decl", "closure", "is_init")

    def __init__(self, decl, closure, is_init):
        self.decl = decl
        self.closure = closure
        self.is_init = is_init

    def bind(self, instance):
        """The method with `this` bound: one more scope that holds the
        instance."""
        return Function(self.decl, Env([instance], self.closure), self.is_init)


class Native:
    """A function of the interpreter itself, by name."""

    __slots__ = ("name",)

    def __init__(self, name):
        self.name = name


class Class:
    __slots__ = ("name", "parent", "methods")

    def __init__(self, name, parent, methods):
        self.name = name
        self.parent = parent
        self.methods = methods

    def find(self, name):
        method = self.methods.get(name)
        if method is None and self.parent is not None:
            return self.parent.find(name)
        return method


class Instance:
    __slots__ = ("of", "fields")

    def __init__(self, of):
        self.of = of
        self.fields = {}

    def get(self, name):
        if name.text in self.fields:
            return self.fields[name.text]
        method = self.of.find(name.text)
        if method is None:
            raise Failure(name, f"Undefined property '{name.text}'.")
        return method.bind(self)


class Failure(Exception):
    """A runtime error and the line it happened on."""

    def __init__(self, token, message):
        self.message = message
        self.line = token.line


# What a statement did: this, or the value it returned.
NEXT = object()

# Lox calls nest at most this deep.
MAX_DEPTH = 3000


def truthy(value):
    return value is not None and value is not False


def equal(a, b):
    # Values of different kinds are never equal, though in Python True == 1.0.
    # Functions, classes and instances are equal to themselves only.
    return type(a) is type(b) and a == b


def shortest(x):
    """The shortest text that reads back as the same number, as Tarn writes
    it: `0.1`, `1e21`, `1.5e-7`."""
    mantissa, _, exponent = repr(x).partition("e")
    # Where two texts of that length are equally near, Python has taken the
    # one that ends in an even digit; Tarn takes the one further from zero.
    shown = Decimal(mantissa + "e" + (exponent or "0"))
    half = Decimal((0, (5,), shown.as_tuple().exponent - 1))
    if Decimal(x).copy_abs() == shown.copy_abs() + half:
        mantissa = mantissa[:-1] + str(int(mantissa[-1]) + 1)
    # An exponent has neither a plus sign nor zeros in front.
    return f"{mantissa}e{int(exponent)}" if exponent else mantissa


def number(x):
    if x != x:
        return "NaN"
    if x - x != 0.0:
        return "Infinity" if x > 0.0 else "-Infinity"
    if x == 0.0 and math.copysign(1.0, x) < 0.0:
        return "-0"
    if x.is_integer() and abs(x) < 1e15:
        return str(int(x))
    return shortest(x)


def show(value):
    match value:
        case None:
            return "nil"
        case bool():
            return "true" if value else "false"
        case float():
            return number(value)
        case str():
            return value
        case Function():
            return f"<fn {value.decl.name.text}>"
        case Native():
            return "<native fn>"
        case Class():
            return value.name
        case Instance():
            return f"{value.of.name} instance"


def divide(x, y):
    try:
        return x / y
    except ZeroDivisionError:
        # Where Python raises, Lox has an infinity or no number at all.
        if x == 0.0 or x != x:
            return math.nan
        return math.copysign(math.inf, x) * math.copysign(1.0, y)


def binary(a, op, b):
    kind = op.kind
    if kind == "==":
        return equal(a, b)
    if kind == "!=":
        return not equal(a, b)
    if kind == "+":
        if type(a) is float and type(b) is float:
            return a + b
        if type(a) is str and type(b) is str:
            return a + b
        raise Failure(op, "Operands must be two numbers or two strings.")
    if type(a) is not float or type(b) is not float:
        raise Failure(op, "Operands must be numbers.")
    if kind == "-":
        return a - b
    if kind == "*":
        return a * b
    if kind == "/":
        return divide(a, b)
    if kind == ">":
        return a > b
    if kind == ">=":
        return a >= b
    if kind == "<":
        return a < b
    if kind == "<=":
        return a <= b
    raise AssertionError(f"`{op.text}` is not a binary operator")


def arity(want, got, paren):
    if want != got:
        raise Failure(paren, f"Expected {want} arguments but got {got}.")


class Lox:
    def __init__(self, out, places):
        self.out = out
        self.places = places
        self.globals = {"clock": Native("clock")}
        self.depth = 0
        # (The Tarn version also keeps `rings`, to free at the end what
        # counting references cannot; here the collector sees to that.)

    def run(self, program):
        """Runs a program; a runtime error is a `Failure` raised."""
        root = Env([], None)
        for statement in program:
            self.exec(statement, root)

    # Statements

    def define(self, name, value, env):
        if env.parent is None:
            self.globals[name.text] = value
        else:
            env.values.append(value)

    def block(self, statements, env):
        for statement in statements:
            flow = self.exec(statement, env)
            if flow is not NEXT:
                return flow
        return NEXT

    # A statement or an expression is handed to the method for its class,
    # found in a table (`execute`, `evaluate`): one step, as `match` on an
    # enum is, where `match` on classes would try them one after the other.

    def exec(self, stmt, env):
        return self.execute[type(stmt)](self, stmt, env)

    def exec_expr(self, stmt, env):
        self.eval(stmt.expr, env)
        return NEXT

    def exec_print(self, stmt, env):
        self.out.print(show(self.eval(stmt.expr, env)))
        return NEXT

    def exec_var(self, stmt, env):
        value = None
        if stmt.initializer is not None:
            value = self.eval(stmt.initializer, env)
        self.define(stmt.name, value, env)
        return NEXT

    def exec_block(self, stmt, env):
        return self.block(stmt.statements, Env([], env))

    def exec_if(self, stmt, env):
        if truthy(self.eval(stmt.condition, env)):
            return self.exec(stmt.then, env)
        if stmt.otherwise is not None:
            return self.exec(stmt.otherwise, env)
        return NEXT

    def exec_while(self, stmt, env):
        while truthy(self.eval(stmt.condition, env)):
            flow = self.exec(stmt.body, env)
            if flow is not NEXT:
                return flow
        return NEXT

    def exec_fun(self, stmt, env):
        self.define(stmt.decl.name, Function(stmt.decl, env, False), env)
        return NEXT

    def exec_return(self, stmt, env):
        if stmt.value is None:
            return None
        return self.eval(stmt.value, env)

    def exec_class(self, stmt, env):
        parent = None
        # Methods of a subclass see one more scope, which holds `super`.
        scope = env
        if stmt.superclass is not None:
            parent = self.eval(stmt.superclass, env)
            if not isinstance(parent, Class):
                raise Failure(stmt.superclass.name, "Superclass must be a class.")
            scope = Env([parent], env)
        table = {}
        for method in stmt.methods:
            table[method.name.text] = Function(method, scope, method.name.text == "init")
        self.define(stmt.name, Class(stmt.name.text, parent, table), env)
        return NEXT

    execute = {
        ExprStmt: exec_expr,
        PrintStmt: exec_print,
        VarStmt: exec_var,
        Block: exec_block,
        IfStmt: exec_if,
        WhileStmt: exec_while,
        FunStmt: exec_fun,
        ReturnStmt: exec_return,
        ClassStmt: exec_class,
    }

    # Expressions

    def eval(self, expr, env):
        return self.evaluate[type(expr)](self, expr, env)

    def eval_literal(self, expr, env):
        return expr.value

    def eval_grouping(self, expr, env):
        return self.eval(expr.inner, env)

    def eval_variable(self, expr, env):
        return self.variable(expr.name, expr.id, env)

    def eval_assign(self, expr, env):
        name = expr.name
        v = self.eval(expr.value, env)
        depth = self.places.depth[expr.id]
        if depth >= 0:
            env.out(depth).values[self.places.slot[expr.id]] = v
        elif name.text in self.globals:
            self.globals[name.text] = v
        else:
            raise Failure(name, f"Undefined variable '{name.text}'.")
        return v

    def eval_unary(self, expr, env):
        v = self.eval(expr.right, env)
        if expr.op.kind == "!":
            return not truthy(v)
        if type(v) is not float:
            raise Failure(expr.op, "Operand must be a number.")
        return -v

    def eval_binary(self, expr, env):
        a = self.eval(expr.left, env)
        b = self.eval(expr.right, env)
        return binary(a, expr.op, b)

    def eval_logical(self, expr, env):
        a = self.eval(expr.left, env)
        # `or` stops at the first true value, `and` at the first false one.
        if truthy(a) == (expr.op.kind == "or"):
            return a
        return self.eval(expr.right, env)

    def eval_call(self, expr, env):
        target = self.eval(expr.callee, env)
        args = [self.eval(argument, env) for argument in expr.arguments]
        return self.call(target, args, expr.paren)

    def eval_get(self, expr, env):
        instance = self.eval(expr.object, env)
        if not isinstance(instance, Instance):
            raise Failure(expr.name, "Only instances have properties.")
        return instance.get(expr.name)

    def eval_set(self, expr, env):
        instance = self.eval(expr.object, env)
        if not isinstance(instance, Instance):
            raise Failure(expr.name, "Only instances have fields.")
        v = self.eval(expr.value, env)
        instance.fields[expr.name.text] = v
        return v

    def eval_this(self, expr, env):
        return self.variable(expr.keyword, expr.id, env)

    def eval_super(self, expr, env):
        # `super` lives one scope outside `this`.
        depth = self.places.depth[expr.id]
        superclass = env.out(depth).values[0]
        instance = env.out(depth - 1).values[0]
        found = superclass.find(expr.method.text)
        if found is None:
            raise Failure(expr.method, f"Undefined property '{expr.method.text}'.")
        return found.bind(instance)

    evaluate = {
        Literal: eval_literal,
        Grouping: eval_grouping,
        Variable: eval_variable,
        Assign: eval_assign,
        Unary: eval_unary,
        Binary: eval_binary,
        Logical: eval_logical,
        Call: eval_call,
        Get: eval_get,
        Set: eval_set,
        This: eval_this,
        Super: eval_super,
    }

    def variable(self, name, id, env):
        depth = self.places.depth[id]
        if depth >= 0:
            return env.out(depth).values[self.places.slot[id]]
        try:
            return self.globals[name.text]
        except KeyError:
            raise Failure(name, f"Undefined variable '{name.text}'.") from None

    def call(self, target, args, paren):
        if isinstance(target, Function):
            arity(len(target.decl.params), len(args), paren)
            return self.invoke(target, args, paren)
        if isinstance(target, Native):
            arity(0, len(args), paren)
            return time.time_ns() // 1_000_000 / 1000.0
        if isinstance(target, Class):
            instance = Instance(target)
            init = target.find("init")
            if init is None:
                arity(0, len(args), paren)
            else:
                arity(len(init.decl.params), len(args), paren)
                self.invoke(init.bind(instance), args, paren)
            return instance
        raise Failure(paren, "Can only call functions and classes.")

    def invoke(self, function, args, paren):
        if self.depth >= MAX_DEPTH:
            raise Failure(paren, "Stack overflow.")
        # The arguments are the first variables of the function's scope.
        env = Env(args, function.closure)
        self.depth += 1
        flow = self.block(function.decl.body, env)
        self.depth -= 1
        if function.is_init:
            # An initializer always returns its instance.
            return function.closure.values[0]
        return None if flow is NEXT else flow


# ---- The program ----


class Stream:
    """Standard output or standard error as a Tarn program has them
    (runtime/src/io.rs): up to `room` bytes wait to be written together, and
    what the system does not take is dropped without a word. (Python's own
    streams raise an exception then, and again when the program ends; and
    where a descriptor is closed there is no stream at all.)"""

    def __init__(self, fd, room):
        self.fd = fd
        self.room = room
        self.waiting = []
        self.size = 0

    def print(self, text):
        # The text of a script is bytes, as a string of Tarn is: in Latin-1
        # every byte is one character, on the way in and on the way out.
        data = (text + "\n").encode("latin-1")
        if self.size + len(data) > self.room:
            self.flush()
        if len(data) >= self.room:
            self.send(data)
        else:
            self.waiting.append(data)
            self.size += len(data)

    def flush(self):
        if self.waiting:
            data = b"".join(self.waiting)
            self.waiting = []
            self.size = 0
            self.send(data)

    def send(self, data):
        rest = memoryview(data)
        try:
            while rest:
                rest = rest[os.write(self.fd, rest) :]
        except OSError:
            pass


# Why a file could not be read, in the words of Tarn (`reason` in
# std/world.tarn, which has them by number).
REASONS = {
    errno.EPERM: "operation not permitted",
    errno.ENOENT: "no such file or directory",
    errno.E2BIG: "argument list too long",
    errno.ENOEXEC: "not a program",
    errno.EAGAIN: "try again",
    errno.EACCES: "permission denied",
    errno.EEXIST: "already exists",
    errno.EXDEV: "symbolic link leaves the sandbox",
    errno.ENOTDIR: "not a directory",
    errno.EISDIR: "is a directory",
    errno.ENOSPC: "no space left",
    errno.EROFS: "read-only file system",
    errno.ENAMETOOLONG: "name too long",
    errno.ENOSYS: "not supported by this system",
    errno.ENOTEMPTY: "directory not empty",
    errno.ELOOP: "too many symbolic links",
}


def run(source, out, err):
    """Runs a Lox program; returns the exit status."""
    errors = []
    tokens = scan(source, errors)
    program = parse(tokens, errors)
    if not errors:
        places = resolve(program, errors)
    if errors:
        for e in errors:
            err.print(e)
        return 65
    try:
        Lox(out, places).run(program)
    except Failure as failure:
        err.print(f"{failure.message}\n[line {failure.line}]")
        return 70
    return 0


def main():
    out = Stream(1, 1 << 16)
    err = Stream(2, 0)
    if len(sys.argv) != 2:
        err.print("usage: lox SCRIPT")
        return 64
    path = sys.argv[1]
    try:
        with open(path, encoding="latin-1", newline="") as f:
            source = f.read()
    except OSError as e:
        reason = REASONS.get(e.errno, f"error {e.errno}")
        err.print(f"{os.fsencode(path).decode('latin-1')}: {reason}")
        return 66
    status = run(source, out, err)
    out.flush()
    return status


# A signal ends this program as it ends the other two. Left alone, Python
# ignores the one for a pipe that nobody reads any more, and turns an
# interrupt into an exception in the thread below that only waits, so that
# the script would run on to its end.
signal.signal(signal.SIGPIPE, signal.SIG_DFL)
if signal.getsignal(signal.SIGINT) is not signal.SIG_IGN:
    signal.signal(signal.SIGINT, signal.SIG_DFL)

# Lox has its own limit on how deep calls nest, and a Lox call is several
# Python calls: Python's limit is taken out of the way, and the work is done
# in a thread with a stack as large as the one Tarn gives a program (older
# Pythons use it for every call).
status = []
sys.setrecursionlimit(2**31 - 1)
threading.stack_size(1 << 30)
thread = threading.Thread(target=lambda: status.append(main()))
thread.start()
thread.join()
sys.exit(status[0] if status else 1)
