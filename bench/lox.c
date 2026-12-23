/* A tree-walking interpreter for Lox, the language of the book "Crafting
   Interpreters" by Robert Nystrom: the program of apps/lox written again in
   C. It mirrors that program part for part (scanner, parser, resolver,
   evaluator) and keeps the same data: environments are arrays of values
   linked to their parent, globals, fields and methods live in hash tables
   by name, and what is on the heap is counted and freed when nothing refers
   to it any more.

     lox SCRIPT

   Exit status: 0, 65 if the script has syntax errors, 70 if it stopped with
   a runtime error, 64 for wrong usage and 66 if the file cannot be read.

   Built with `gcc -O2 -o lox lox.c -lm` (bench/run.py; tests/ports.rs adds
   -Wall -Wextra -Werror), for Linux with the GNU C library: like a Tarn
   program it runs on a stack of 1 GiB that it maps for itself, see the end
   of this file. */
#include <errno.h>
#include <math.h>
#include <stdarg.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <time.h>
#include <ucontext.h>
#include <unistd.h>

static void *grow(void *old, size_t size)
{
    void *p = realloc(old, size);
    if (!p) {
        fputs("out of memory\n", stderr);
        exit(1);
    }
    return p;
}

static void *alloc(size_t size)
{
    return grow(NULL, size);
}

static void *zeroed(size_t size)
{
    return memset(alloc(size), 0, size);
}

/* Pointers, in the order they were added. A count, a length, a position or
   a line is a `long` everywhere, which is as wide as an address: an `int`
   stops at 2 GiB, and a string or a script can be longer. */
struct list {
    void **items;
    long count, room;
};

static void push(struct list *list, void *item)
{
    if (list->count == list->room) {
        list->room = list->room ? list->room * 2 : 4;
        list->items = grow(list->items, list->room * sizeof *list->items);
    }
    list->items[list->count++] = item;
}

/* ---- The scanner: source text to tokens ---- */

enum kind {
    T_LEFT_PAREN, T_RIGHT_PAREN, T_LEFT_BRACE, T_RIGHT_BRACE, T_COMMA, T_DOT,
    T_MINUS, T_PLUS, T_SEMICOLON, T_SLASH, T_STAR, T_BANG, T_BANG_EQUAL,
    T_EQUAL, T_EQUAL_EQUAL, T_GREATER, T_GREATER_EQUAL, T_LESS, T_LESS_EQUAL,
    T_IDENTIFIER, T_STRING, T_NUMBER, T_AND, T_CLASS, T_ELSE, T_FALSE, T_FUN,
    T_FOR, T_IF, T_NIL, T_OR, T_PRINT, T_RETURN, T_SUPER, T_THIS, T_TRUE,
    T_VAR, T_WHILE, T_END
};

struct token {
    enum kind kind;
    const char *text; /* as written, in the source; a string keeps its quotes */
    long len;
    long line;
};

static const struct {
    const char *word;
    enum kind kind;
} keywords[] = {
    {"and", T_AND},       {"class", T_CLASS}, {"else", T_ELSE},   {"false", T_FALSE},
    {"for", T_FOR},       {"fun", T_FUN},     {"if", T_IF},       {"nil", T_NIL},
    {"or", T_OR},         {"print", T_PRINT}, {"return", T_RETURN}, {"super", T_SUPER},
    {"this", T_THIS},     {"true", T_TRUE},   {"var", T_VAR},     {"while", T_WHILE},
};

static const char *source;
static long length;    /* of the source */
static long start, at; /* where the token being read starts; the next byte */
static long line = 1;
static struct token *tokens; /* ends with T_END */
static long ntokens, tokens_room;
static long errors; /* syntax errors reported so far */

static bool is(const struct token *token, const char *word)
{
    return (long)strlen(word) == token->len && memcmp(token->text, word, token->len) == 0;
}

static bool same_text(const struct token *a, const struct token *b)
{
    return a->len == b->len && memcmp(a->text, b->text, a->len) == 0;
}

static void add(enum kind kind)
{
    if (ntokens == tokens_room) {
        tokens_room = tokens_room ? tokens_room * 2 : 256;
        tokens = grow(tokens, tokens_room * sizeof *tokens);
    }
    tokens[ntokens++] = (struct token){kind, source + start, at - start, line};
}

/* The byte at a position, or 0 at the end. */
static int byte(long i)
{
    return i < length ? (unsigned char)source[i] : 0;
}

static bool match(int c)
{
    if (byte(at) != c)
        return false;
    at++;
    return true;
}

static bool is_digit(int c)
{
    return c >= '0' && c <= '9';
}

static bool is_alpha(int c)
{
    return (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') || c == '_';
}

static void scan_error(const char *message)
{
    fprintf(stderr, "[line %ld] Error: %s\n", line, message);
    errors++;
}

static void scan_string(void)
{
    while (at < length && source[at] != '"') {
        if (source[at] == '\n')
            line++;
        at++;
    }
    if (at >= length) {
        scan_error("Unterminated string.");
        return;
    }
    at++;
    add(T_STRING);
}

static void scan_number(void)
{
    while (is_digit(byte(at)))
        at++;
    /* A fraction needs a digit after the dot: `1.` is a number and a dot. */
    if (byte(at) == '.' && is_digit(byte(at + 1))) {
        at++;
        while (is_digit(byte(at)))
            at++;
    }
    add(T_NUMBER);
}

static void scan_identifier(void)
{
    while (is_alpha(byte(at)) || is_digit(byte(at)))
        at++;
    add(T_IDENTIFIER);
    struct token *word = &tokens[ntokens - 1];
    for (size_t i = 0; i < sizeof keywords / sizeof *keywords; i++)
        if (is(word, keywords[i].word))
            word->kind = keywords[i].kind;
}

static void scan_token(void)
{
    int c = (unsigned char)source[at++];
    switch (c) {
    case '(': add(T_LEFT_PAREN); break;
    case ')': add(T_RIGHT_PAREN); break;
    case '{': add(T_LEFT_BRACE); break;
    case '}': add(T_RIGHT_BRACE); break;
    case ',': add(T_COMMA); break;
    case '.': add(T_DOT); break;
    case '-': add(T_MINUS); break;
    case '+': add(T_PLUS); break;
    case ';': add(T_SEMICOLON); break;
    case '*': add(T_STAR); break;
    case '!': add(match('=') ? T_BANG_EQUAL : T_BANG); break;
    case '=': add(match('=') ? T_EQUAL_EQUAL : T_EQUAL); break;
    case '<': add(match('=') ? T_LESS_EQUAL : T_LESS); break;
    case '>': add(match('=') ? T_GREATER_EQUAL : T_GREATER); break;
    case '/':
        if (match('/')) {
            /* A comment runs to the end of the line. */
            while (at < length && source[at] != '\n')
                at++;
        } else {
            add(T_SLASH);
        }
        break;
    case ' ':
    case '\r':
    case '\t':
        break;
    case '\n':
        line++;
        break;
    case '"':
        scan_string();
        break;
    default:
        if (is_digit(c))
            scan_number();
        else if (is_alpha(c))
            scan_identifier();
        else
            scan_error("Unexpected character.");
    }
}

/* What cannot be a token is reported and left out. */
static void scan(void)
{
    while (at < length) {
        start = at;
        scan_token();
    }
    start = at;
    add(T_END);
}

/* ---- The syntax tree ---- */

/* Text on the heap, counted like every heap object (see the values). */
struct string {
    long refs;
    long len;
    char text[];
};

enum expr_kind {
    E_NIL, E_BOOL, E_NUM, E_STR, E_VARIABLE, E_ASSIGN, E_UNARY, E_BINARY,
    E_LOGICAL, E_GROUPING, E_CALL, E_GET, E_SET, E_THIS, E_SUPER
};

struct expr {
    enum expr_kind kind;
    /* Names a use of a variable, of `this` or of `super`: the resolver
       records under it where the variable lives. */
    long id;
    /* The name, the operator, the keyword, or the closing parenthesis of a
       call (for error messages). */
    struct token *token;
    /* The operands; the callee; the object of a property (left) and the
       value assigned (right); what is in parentheses (left). */
    struct expr *left, *right;
    struct list arguments; /* of a call */
    union {
        bool truth;
        double number;
        struct string *string;
        struct token *method; /* of `super.method` */
    } as;
};

struct fun_decl {
    struct token *name;
    struct list params; /* tokens */
    struct list body;
};

enum stmt_kind {
    S_EXPR, S_PRINT, S_VAR, S_BLOCK, S_IF, S_WHILE, S_FUN, S_RETURN, S_CLASS
};

struct stmt {
    enum stmt_kind kind;
    struct token *token; /* the name of a variable or a class, or `return` */
    /* The expression, initializer, condition, returned value or superclass
       (a variable); NULL where there is none. */
    struct expr *expr;
    struct stmt *body, *otherwise; /* of `if` and `while` */
    struct list list;              /* the statements of a block, the methods of a class */
    struct fun_decl *fun;
};

/* ---- The parser: tokens to a syntax tree, by recursive descent ----

   A function that cannot parse what it was asked for reports the error and
   returns NULL (false for a block). */

static long current; /* the next token */
static long ids;     /* uses of variables numbered so far */

static struct expr *expression(void);
static struct stmt *declaration(void);
static struct stmt *statement(void);

static struct token *peek(void)
{
    return &tokens[current];
}

static struct token *previous(void)
{
    return &tokens[current - 1];
}

static bool check(enum kind kind)
{
    return peek()->kind == kind;
}

static bool at_end(void)
{
    return check(T_END);
}

static struct token *advance(void)
{
    if (!at_end())
        current++;
    return previous();
}

static bool take(enum kind kind)
{
    if (!check(kind))
        return false;
    current++;
    return true;
}

static void report(const struct token *token, const char *format, va_list args)
{
    fprintf(stderr, "[line %ld] Error at ", token->line);
    if (token->kind == T_END) {
        fputs("end", stderr);
    } else {
        fputc('\'', stderr);
        fwrite(token->text, 1, token->len, stderr);
        fputc('\'', stderr);
    }
    fputs(": ", stderr);
    vfprintf(stderr, format, args);
    fputc('\n', stderr);
    errors++;
}

static void error_at(const struct token *token, const char *format, ...)
{
    va_list args;
    va_start(args, format);
    report(token, format, args);
    va_end(args);
}

/* The next token if it is of the kind, and past it. */
static struct token *expect(enum kind kind, const char *format, ...)
{
    if (check(kind))
        return advance();
    va_list args;
    va_start(args, format);
    report(peek(), format, args);
    va_end(args);
    return NULL;
}

/* Skips to where the next statement probably starts, so that one run
   reports every error. */
static void synchronize(void)
{
    advance();
    while (!at_end()) {
        if (previous()->kind == T_SEMICOLON)
            return;
        switch (peek()->kind) {
        case T_CLASS:
        case T_FUN:
        case T_VAR:
        case T_FOR:
        case T_IF:
        case T_WHILE:
        case T_PRINT:
        case T_RETURN:
            return;
        default:
            break;
        }
        advance();
    }
}

static struct expr *new_expr(enum expr_kind kind, struct token *token, struct expr *left,
                             struct expr *right)
{
    struct expr *e = zeroed(sizeof *e);
    e->kind = kind;
    e->token = token;
    e->left = left;
    e->right = right;
    return e;
}

/* An expression that the resolver gives a place: a use of a variable. */
static struct expr *new_use(enum expr_kind kind, struct token *token, struct expr *value)
{
    struct expr *e = new_expr(kind, token, NULL, value);
    e->id = ++ids;
    return e;
}

static struct stmt *new_stmt(enum stmt_kind kind, struct token *token, struct expr *expr)
{
    struct stmt *s = zeroed(sizeof *s);
    s->kind = kind;
    s->token = token;
    s->expr = expr;
    return s;
}

static struct stmt *block_of(struct stmt *first, struct stmt *second)
{
    struct stmt *s = new_stmt(S_BLOCK, NULL, NULL);
    push(&s->list, first);
    push(&s->list, second);
    return s;
}

/* The statements up to the closing brace. An error inside a block is
   reported and the block goes on. */
static bool block(struct list *statements)
{
    while (!check(T_RIGHT_BRACE) && !at_end()) {
        struct stmt *s = declaration();
        if (s)
            push(statements, s);
        else
            synchronize();
    }
    return expect(T_RIGHT_BRACE, "Expect '}' after block.") != NULL;
}

/* A function or a method, from its name on. */
static struct fun_decl *function(const char *kind)
{
    struct fun_decl *f = zeroed(sizeof *f);
    f->name = expect(T_IDENTIFIER, "Expect %s name.", kind);
    if (!f->name || !expect(T_LEFT_PAREN, "Expect '(' after %s name.", kind))
        return NULL;
    if (!check(T_RIGHT_PAREN)) {
        do {
            if (f->params.count >= 255)
                error_at(peek(), "Can't have more than 255 parameters.");
            struct token *param = expect(T_IDENTIFIER, "Expect parameter name.");
            if (!param)
                return NULL;
            push(&f->params, param);
        } while (take(T_COMMA));
    }
    if (!expect(T_RIGHT_PAREN, "Expect ')' after parameters.") ||
        !expect(T_LEFT_BRACE, "Expect '{' before %s body.", kind) || !block(&f->body))
        return NULL;
    return f;
}

static struct stmt *class_declaration(void)
{
    struct token *name = expect(T_IDENTIFIER, "Expect class name.");
    if (!name)
        return NULL;
    struct expr *superclass = NULL;
    if (take(T_LESS)) {
        struct token *parent = expect(T_IDENTIFIER, "Expect superclass name.");
        if (!parent)
            return NULL;
        superclass = new_use(E_VARIABLE, parent, NULL);
    }
    if (!expect(T_LEFT_BRACE, "Expect '{' before class body."))
        return NULL;
    struct stmt *s = new_stmt(S_CLASS, name, superclass);
    while (!check(T_RIGHT_BRACE) && !at_end()) {
        struct fun_decl *method = function("method");
        if (!method)
            return NULL;
        push(&s->list, method);
    }
    if (!expect(T_RIGHT_BRACE, "Expect '}' after class body."))
        return NULL;
    return s;
}

static struct stmt *var_declaration(void)
{
    struct token *name = expect(T_IDENTIFIER, "Expect variable name.");
    if (!name)
        return NULL;
    struct expr *initializer = NULL;
    if (take(T_EQUAL) && !(initializer = expression()))
        return NULL;
    if (!expect(T_SEMICOLON, "Expect ';' after variable declaration."))
        return NULL;
    return new_stmt(S_VAR, name, initializer);
}

static struct stmt *declaration(void)
{
    if (take(T_CLASS))
        return class_declaration();
    if (take(T_FUN)) {
        struct fun_decl *f = function("function");
        if (!f)
            return NULL;
        struct stmt *s = new_stmt(S_FUN, f->name, NULL);
        s->fun = f;
        return s;
    }
    if (take(T_VAR))
        return var_declaration();
    return statement();
}

static struct stmt *expression_statement(void)
{
    struct expr *e = expression();
    if (!e || !expect(T_SEMICOLON, "Expect ';' after expression."))
        return NULL;
    return new_stmt(S_EXPR, NULL, e);
}

/* `for` is written in terms of `while`:
     for (init; cond; step) body   becomes   { init; while (cond) { body; step; } } */
static struct stmt *for_statement(void)
{
    if (!expect(T_LEFT_PAREN, "Expect '(' after 'for'."))
        return NULL;
    struct stmt *initializer = NULL;
    if (take(T_SEMICOLON)) {
        /* No initializer. */
    } else if (take(T_VAR)) {
        if (!(initializer = var_declaration()))
            return NULL;
    } else if (!(initializer = expression_statement())) {
        return NULL;
    }
    struct expr *condition;
    if (check(T_SEMICOLON)) {
        condition = new_expr(E_BOOL, NULL, NULL, NULL);
        condition->as.truth = true;
    } else if (!(condition = expression())) {
        return NULL;
    }
    if (!expect(T_SEMICOLON, "Expect ';' after loop condition."))
        return NULL;
    struct expr *increment = NULL;
    if (!check(T_RIGHT_PAREN) && !(increment = expression()))
        return NULL;
    if (!expect(T_RIGHT_PAREN, "Expect ')' after for clauses."))
        return NULL;
    struct stmt *body = statement();
    if (!body)
        return NULL;
    if (increment)
        body = block_of(body, new_stmt(S_EXPR, NULL, increment));
    struct stmt *loop = new_stmt(S_WHILE, NULL, condition);
    loop->body = body;
    return initializer ? block_of(initializer, loop) : loop;
}

static struct stmt *if_statement(void)
{
    if (!expect(T_LEFT_PAREN, "Expect '(' after 'if'."))
        return NULL;
    struct expr *condition = expression();
    if (!condition || !expect(T_RIGHT_PAREN, "Expect ')' after if condition."))
        return NULL;
    struct stmt *s = new_stmt(S_IF, NULL, condition);
    if (!(s->body = statement()))
        return NULL;
    if (take(T_ELSE) && !(s->otherwise = statement()))
        return NULL;
    return s;
}

static struct stmt *statement(void)
{
    if (take(T_FOR))
        return for_statement();
    if (take(T_IF))
        return if_statement();
    if (take(T_PRINT)) {
        struct expr *value = expression();
        if (!value || !expect(T_SEMICOLON, "Expect ';' after value."))
            return NULL;
        return new_stmt(S_PRINT, NULL, value);
    }
    if (take(T_RETURN)) {
        struct token *keyword = previous();
        struct expr *value = NULL;
        if (!check(T_SEMICOLON) && !(value = expression()))
            return NULL;
        if (!expect(T_SEMICOLON, "Expect ';' after return value."))
            return NULL;
        return new_stmt(S_RETURN, keyword, value);
    }
    if (take(T_WHILE)) {
        if (!expect(T_LEFT_PAREN, "Expect '(' after 'while'."))
            return NULL;
        struct expr *condition = expression();
        if (!condition || !expect(T_RIGHT_PAREN, "Expect ')' after condition."))
            return NULL;
        struct stmt *s = new_stmt(S_WHILE, NULL, condition);
        return (s->body = statement()) ? s : NULL;
    }
    if (take(T_LEFT_BRACE)) {
        struct stmt *s = new_stmt(S_BLOCK, NULL, NULL);
        return block(&s->list) ? s : NULL;
    }
    return expression_statement();
}

static double number_of(const struct token *token)
{
    char *text = alloc(token->len + 1);
    memcpy(text, token->text, token->len);
    text[token->len] = '\0';
    double x = strtod(text, NULL);
    free(text);
    return x;
}

static struct string *new_string(long len)
{
    struct string *s = alloc(sizeof *s + len);
    s->refs = 1;
    s->len = len;
    return s;
}

static struct expr *primary(void)
{
    struct token *token = peek();
    struct expr *e;
    switch (token->kind) {
    case T_FALSE:
    case T_TRUE:
        current++;
        e = new_expr(E_BOOL, token, NULL, NULL);
        e->as.truth = token->kind == T_TRUE;
        return e;
    case T_NIL:
        current++;
        return new_expr(E_NIL, token, NULL, NULL);
    case T_NUMBER:
        current++;
        e = new_expr(E_NUM, token, NULL, NULL);
        e->as.number = number_of(token);
        return e;
    case T_STRING:
        current++;
        e = new_expr(E_STR, token, NULL, NULL);
        e->as.string = new_string(token->len - 2);
        memcpy(e->as.string->text, token->text + 1, token->len - 2);
        return e;
    case T_SUPER: {
        current++;
        if (!expect(T_DOT, "Expect '.' after 'super'."))
            return NULL;
        struct token *method = expect(T_IDENTIFIER, "Expect superclass method name.");
        if (!method)
            return NULL;
        e = new_use(E_SUPER, token, NULL);
        e->as.method = method;
        return e;
    }
    case T_THIS:
        current++;
        return new_use(E_THIS, token, NULL);
    case T_IDENTIFIER:
        current++;
        return new_use(E_VARIABLE, token, NULL);
    case T_LEFT_PAREN:
        current++;
        e = expression();
        if (!e || !expect(T_RIGHT_PAREN, "Expect ')' after expression."))
            return NULL;
        return new_expr(E_GROUPING, token, e, NULL);
    default:
        error_at(token, "Expect expression.");
        return NULL;
    }
}

static struct expr *finish_call(struct expr *callee)
{
    struct expr *e = new_expr(E_CALL, NULL, callee, NULL);
    if (!check(T_RIGHT_PAREN)) {
        do {
            if (e->arguments.count >= 255)
                error_at(peek(), "Can't have more than 255 arguments.");
            struct expr *argument = expression();
            if (!argument)
                return NULL;
            push(&e->arguments, argument);
        } while (take(T_COMMA));
    }
    e->token = expect(T_RIGHT_PAREN, "Expect ')' after arguments.");
    return e->token ? e : NULL;
}

static struct expr *call_expression(void)
{
    struct expr *e = primary();
    while (e) {
        if (take(T_LEFT_PAREN)) {
            e = finish_call(e);
        } else if (take(T_DOT)) {
            struct token *name = expect(T_IDENTIFIER, "Expect property name after '.'.");
            if (!name)
                return NULL;
            e = new_expr(E_GET, name, e, NULL);
        } else {
            break;
        }
    }
    return e;
}

static struct expr *unary(void)
{
    if (take(T_BANG) || take(T_MINUS)) {
        struct token *op = previous();
        struct expr *right = unary();
        return right ? new_expr(E_UNARY, op, NULL, right) : NULL;
    }
    return call_expression();
}

/* How tightly a binary operator binds, from 1 for `or` to 6 for `*`; 0 for
   a token that is no binary operator. */
static int binding(enum kind kind)
{
    switch (kind) {
    case T_OR: return 1;
    case T_AND: return 2;
    case T_BANG_EQUAL:
    case T_EQUAL_EQUAL: return 3;
    case T_GREATER:
    case T_GREATER_EQUAL:
    case T_LESS:
    case T_LESS_EQUAL: return 4;
    case T_MINUS:
    case T_PLUS: return 5;
    case T_SLASH:
    case T_STAR: return 6;
    default: return 0;
    }
}

/* Operands with the operators of one level between them, grouped from the
   left; an operand is an expression of the next level. */
static struct expr *binary_expression(int level)
{
    if (level > 6)
        return unary();
    struct expr *e = binary_expression(level + 1);
    while (e && binding(peek()->kind) == level) {
        struct token *op = advance();
        struct expr *right = binary_expression(level + 1);
        if (!right)
            return NULL;
        e = new_expr(level <= 2 ? E_LOGICAL : E_BINARY, op, e, right);
    }
    return e;
}

static struct expr *assignment(void)
{
    struct expr *e = binary_expression(1);
    if (e && take(T_EQUAL)) {
        struct token *equals = previous();
        struct expr *value = assignment();
        if (!value)
            return NULL;
        if (e->kind == E_VARIABLE || e->kind == E_GET) {
            /* The target is written like a use, and is made into the
               assignment. */
            struct expr *target = e;
            if (e->kind == E_VARIABLE)
                e = new_use(E_ASSIGN, target->token, value);
            else
                e = new_expr(E_SET, target->token, target->left, value);
            free(target);
            return e;
        }
        /* Reported, but not a reason to skip anything. */
        error_at(equals, "Invalid assignment target.");
    }
    return e;
}

static struct expr *expression(void)
{
    return assignment();
}

/* The statements of a program. After a syntax error the parser skips to the
   next statement and goes on. */
static void parse(struct list *program)
{
    while (!at_end()) {
        struct stmt *s = declaration();
        if (s)
            push(program, s);
        else
            synchronize();
    }
}

/* ---- Values ---- */

/* The kinds from V_STR on live on the heap and are counted. */
enum value_kind { V_NIL, V_BOOL, V_NUM, V_NATIVE, V_STR, V_FUN, V_CLASS, V_INSTANCE };

struct value {
    enum value_kind kind;
    union {
        bool truth;
        double number;
        const char *native; /* a function of the interpreter itself, by name */
        struct string *string;
        struct function *function;
        struct class *class;
        struct instance *instance;
        long *refs; /* the count that every heap object starts with */
    } as;
};

/* Values by name. A name is text that outlives the table: a piece of the
   source or a constant. */
struct entry {
    const char *key; /* NULL in an empty slot */
    long len;
    struct value value;
};

struct table {
    struct entry *entries;
    long count, room; /* room is a power of two */
};

/* The variables of one scope, in order of declaration. The outermost
   environment stays empty: globals are kept by name. */
struct env {
    long refs;
    struct env *parent;
    struct value *values;
    long count, room;
};

struct function {
    long refs;
    struct fun_decl *decl;
    struct env *closure;
    bool is_init;
};

struct class {
    long refs;
    struct token *name;
    struct class *parent;
    struct table methods;
};

struct instance {
    long refs;
    struct class *of;
    struct table fields;
};

static const struct value nil = {V_NIL, {0}};

static struct value truth(bool b)
{
    struct value v = {V_BOOL, {.truth = b}};
    return v;
}

static struct value num(double x)
{
    struct value v = {V_NUM, {.number = x}};
    return v;
}

static struct value object(enum value_kind kind, void *o)
{
    struct value v = {kind, {.refs = o}};
    return v;
}

static struct value retain(struct value v)
{
    if (v.kind >= V_STR)
        ++*v.as.refs;
    return v;
}

static void release(struct value v);

static void release_env(struct env *env)
{
    while (env && --env->refs == 0) {
        struct env *parent = env->parent;
        for (long i = 0; i < env->count; i++)
            release(env->values[i]);
        free(env->values);
        free(env);
        env = parent;
    }
}

static void free_table(struct table *t)
{
    for (long i = 0; i < t->room; i++)
        if (t->entries[i].key)
            release(t->entries[i].value);
    free(t->entries);
    t->entries = NULL;
    t->count = t->room = 0;
}

/* Objects that nothing refers to any more and that are not freed yet. A
   chain of a million objects must not recurse a million deep, so what dies
   while another object is being freed waits here. */
static struct value *dying;
static long ndying, dying_room;
static bool freeing;

static void release(struct value v)
{
    if (v.kind < V_STR || --*v.as.refs > 0)
        return;
    if (v.kind == V_STR) {
        free(v.as.string);
        return;
    }
    if (ndying == dying_room) {
        dying_room = dying_room ? dying_room * 2 : 64;
        dying = grow(dying, dying_room * sizeof *dying);
    }
    dying[ndying++] = v;
    if (freeing)
        return;
    freeing = true;
    while (ndying > 0) {
        v = dying[--ndying];
        if (v.kind == V_FUN) {
            release_env(v.as.function->closure);
        } else if (v.kind == V_CLASS) {
            if (v.as.class->parent)
                release(object(V_CLASS, v.as.class->parent));
            free_table(&v.as.class->methods);
        } else {
            release(object(V_CLASS, v.as.instance->of));
            free_table(&v.as.instance->fields);
        }
        free(v.as.refs);
    }
    freeing = false;
}

static uint32_t hash(const char *key, long len)
{
    uint32_t h = 2166136261u;
    for (long i = 0; i < len; i++)
        h = (h ^ (unsigned char)key[i]) * 16777619u;
    return h;
}

/* The slot of a key, or the empty slot where it belongs. */
static struct entry *find(struct entry *entries, long room, const char *key, long len)
{
    size_t i = hash(key, len) & (room - 1);
    while (entries[i].key && (entries[i].len != len || memcmp(entries[i].key, key, len) != 0))
        i = (i + 1) & (room - 1);
    return &entries[i];
}

/* The value of a key, or NULL. */
static struct value *table_get(const struct table *t, const char *key, long len)
{
    if (t->count == 0)
        return NULL;
    struct entry *e = find(t->entries, t->room, key, len);
    return e->key ? &e->value : NULL;
}

/* Gives a key a value, its first or a new one. The table takes over the
   caller's reference to the value. */
static void table_set(struct table *t, const char *key, long len, struct value value)
{
    if ((t->count + 1) * 4 > t->room * 3) {
        long room = t->room ? t->room * 2 : 8;
        struct entry *bigger = zeroed(room * sizeof *bigger);
        for (long i = 0; i < t->room; i++)
            if (t->entries[i].key)
                *find(bigger, room, t->entries[i].key, t->entries[i].len) = t->entries[i];
        free(t->entries);
        t->entries = bigger;
        t->room = room;
    }
    struct entry *e = find(t->entries, t->room, key, len);
    if (e->key) {
        struct value old = e->value;
        e->value = value;
        release(old);
    } else {
        e->key = key;
        e->len = len;
        e->value = value;
        t->count++;
    }
}

/* ---- The resolver ----

   What can be known before a program runs: for every use of a local
   variable, where the variable lives; and the mistakes that need no running
   to find. */

/* Indexed by the number of a use. How many scopes out from the use the
   variable lives, -1 for a global, which is looked up by name when the
   program runs; and which variable of that scope it is, counted in order of
   declaration. */
static long *place_depth, *place_slot;

struct scope {
    struct table names;            /* name to slot, as a number */
    const struct token *declaring; /* the variable whose initializer is being looked at, or NULL */
};

static struct scope *scopes; /* the innermost last */
static long nscopes, scopes_room;
static enum { NOT_IN_FUN, IN_FUN, IN_METHOD, IN_INIT } in_fun;
static enum { NOT_IN_CLASS, IN_CLASS, IN_SUBCLASS } in_class;

static void resolve_stmts(struct list *list);
static void resolve_expr(struct expr *e);

static void begin_scope(void)
{
    if (nscopes == scopes_room) {
        scopes_room = scopes_room ? scopes_room * 2 : 16;
        scopes = grow(scopes, scopes_room * sizeof *scopes);
    }
    memset(&scopes[nscopes++], 0, sizeof *scopes);
}

/* A scope that holds one variable the program did not write: `this` or
   `super`. */
static void begin_scope_with(const char *name)
{
    begin_scope();
    table_set(&scopes[nscopes - 1].names, name, (long)strlen(name), num(0));
}

static void end_scope(void)
{
    free_table(&scopes[--nscopes].names);
}

static void declare(struct token *name)
{
    if (nscopes == 0)
        return;
    struct scope *scope = &scopes[nscopes - 1];
    if (table_get(&scope->names, name->text, name->len)) {
        error_at(name, "Already a variable with this name in this scope.");
        return;
    }
    table_set(&scope->names, name->text, name->len, num(scope->names.count));
    scope->declaring = name;
}

static void define(void)
{
    if (nscopes > 0)
        scopes[nscopes - 1].declaring = NULL;
}

/* A local variable has no place before its initializer has run, so there it
   can be neither read nor assigned. (An initializer is an expression and
   opens no scope: the variable being declared is in the innermost one.) */
static void not_declaring(const struct token *name)
{
    const struct token *declaring = nscopes > 0 ? scopes[nscopes - 1].declaring : NULL;
    if (declaring && same_text(declaring, name))
        error_at(name, "Can't read local variable in its own initializer.");
}

/* Records where the variable of use `id` lives. */
static void place(const struct token *name, long id)
{
    long depth = 0;
    for (long i = nscopes - 1; i >= 0; i--, depth++) {
        struct value *slot = table_get(&scopes[i].names, name->text, name->len);
        if (slot) {
            place_depth[id] = depth;
            place_slot[id] = (long)slot->as.number;
            return;
        }
    }
}

/* Parameters and body share one scope. */
static void resolve_function(struct fun_decl *f, int kind)
{
    int enclosing = in_fun;
    in_fun = kind;
    begin_scope();
    for (long i = 0; i < f->params.count; i++) {
        declare(f->params.items[i]);
        define();
    }
    resolve_stmts(&f->body);
    end_scope();
    in_fun = enclosing;
}

static void resolve_stmt(struct stmt *s)
{
    switch (s->kind) {
    case S_EXPR:
    case S_PRINT:
        resolve_expr(s->expr);
        break;
    case S_VAR:
        declare(s->token);
        if (s->expr)
            resolve_expr(s->expr);
        define();
        break;
    case S_BLOCK:
        begin_scope();
        resolve_stmts(&s->list);
        end_scope();
        break;
    case S_IF:
        resolve_expr(s->expr);
        resolve_stmt(s->body);
        if (s->otherwise)
            resolve_stmt(s->otherwise);
        break;
    case S_WHILE:
        resolve_expr(s->expr);
        resolve_stmt(s->body);
        break;
    case S_FUN:
        /* Defined before its body, so that it can call itself. */
        declare(s->token);
        define();
        resolve_function(s->fun, IN_FUN);
        break;
    case S_RETURN:
        if (in_fun == NOT_IN_FUN)
            error_at(s->token, "Can't return from top-level code.");
        if (s->expr) {
            if (in_fun == IN_INIT)
                error_at(s->token, "Can't return a value from an initializer.");
            resolve_expr(s->expr);
        }
        break;
    case S_CLASS: {
        int enclosing = in_class;
        in_class = IN_CLASS;
        declare(s->token);
        define();
        if (s->expr) {
            if (same_text(s->expr->token, s->token))
                error_at(s->expr->token, "A class can't inherit from itself.");
            in_class = IN_SUBCLASS;
            resolve_expr(s->expr);
            begin_scope_with("super");
        }
        begin_scope_with("this");
        for (long i = 0; i < s->list.count; i++) {
            struct fun_decl *method = s->list.items[i];
            resolve_function(method, is(method->name, "init") ? IN_INIT : IN_METHOD);
        }
        end_scope();
        if (s->expr)
            end_scope();
        in_class = enclosing;
        break;
    }
    }
}

static void resolve_stmts(struct list *list)
{
    for (long i = 0; i < list->count; i++)
        resolve_stmt(list->items[i]);
}

static void resolve_expr(struct expr *e)
{
    switch (e->kind) {
    case E_NIL:
    case E_BOOL:
    case E_NUM:
    case E_STR:
        break;
    case E_VARIABLE:
        not_declaring(e->token);
        place(e->token, e->id);
        break;
    case E_ASSIGN:
        not_declaring(e->token);
        resolve_expr(e->right);
        place(e->token, e->id);
        break;
    case E_UNARY:
        resolve_expr(e->right);
        break;
    case E_BINARY:
    case E_LOGICAL:
        resolve_expr(e->left);
        resolve_expr(e->right);
        break;
    case E_GROUPING:
    case E_GET:
        resolve_expr(e->left);
        break;
    case E_CALL:
        resolve_expr(e->left);
        for (long i = 0; i < e->arguments.count; i++)
            resolve_expr(e->arguments.items[i]);
        break;
    case E_SET:
        resolve_expr(e->right);
        resolve_expr(e->left);
        break;
    case E_THIS:
        if (in_class == NOT_IN_CLASS) {
            error_at(e->token, "Can't use 'this' outside of a class.");
            break;
        }
        place(e->token, e->id);
        break;
    case E_SUPER:
        if (in_class == NOT_IN_CLASS)
            error_at(e->token, "Can't use 'super' outside of a class.");
        else if (in_class == IN_CLASS)
            error_at(e->token, "Can't use 'super' in a class with no superclass.");
        place(e->token, e->id);
        break;
    }
}

static void resolve(struct list *program)
{
    place_depth = alloc((ids + 1) * sizeof *place_depth);
    place_slot = alloc((ids + 1) * sizeof *place_slot);
    for (long i = 0; i <= ids; i++) {
        place_depth[i] = -1;
        place_slot[i] = 0;
    }
    resolve_stmts(program);
}

/* ---- The evaluator: runs a resolved syntax tree ----

   An expression gives its value with a reference that the caller owns. */

/* Lox calls nest at most this deep. */
#define MAX_DEPTH 3000

static struct table globals;
/* Environments that hold a function or class declared in them. Such a
   function refers back to its environment, and reference counting never
   frees a ring; `run` empties these when the program is over. */
static struct list rings;
static int calls; /* how deep the calls are nested */

static struct value eval(struct expr *e, struct env *env);
static bool exec(struct stmt *s, struct env *env, struct value *result);

/* A runtime error: it ends the program. */
static _Noreturn void fail(const struct token *token, const char *format, ...)
{
    va_list args;
    va_start(args, format);
    vfprintf(stderr, format, args);
    va_end(args);
    fprintf(stderr, "\n[line %ld]\n", token->line);
    exit(70);
}

/* A runtime error about a name: the message is the name between two texts.
   (A name can be longer than the `int` that `%.*s` takes.) */
static _Noreturn void fail_name(const struct token *name, const char *before, const char *after)
{
    fputs(before, stderr);
    fwrite(name->text, 1, name->len, stderr);
    fprintf(stderr, "%s\n[line %ld]\n", after, name->line);
    exit(70);
}

/* A new environment with the given values, which it takes over. */
static struct env *new_env(struct value *values, long count, struct env *parent)
{
    struct env *env = alloc(sizeof *env);
    env->refs = 1;
    env->parent = parent;
    if (parent)
        parent->refs++;
    env->values = values;
    env->count = env->room = count;
    return env;
}

/* The environment so many scopes out. */
static struct env *outward(struct env *env, long depth)
{
    while (depth-- > 0)
        env = env->parent;
    return env;
}

static struct value new_function(struct fun_decl *decl, struct env *closure, bool is_init)
{
    struct function *f = alloc(sizeof *f);
    f->refs = 1;
    f->decl = decl;
    f->closure = closure;
    closure->refs++;
    f->is_init = is_init;
    return object(V_FUN, f);
}

static bool truthy(struct value v)
{
    return v.kind != V_NIL && (v.kind != V_BOOL || v.as.truth);
}

static bool equal(struct value a, struct value b)
{
    if (a.kind != b.kind)
        return false;
    switch (a.kind) {
    case V_NIL:
        return true;
    case V_BOOL:
        return a.as.truth == b.as.truth;
    case V_NUM:
        return a.as.number == b.as.number;
    case V_NATIVE:
        return strcmp(a.as.native, b.as.native) == 0;
    case V_STR:
        return a.as.string->len == b.as.string->len &&
               memcmp(a.as.string->text, b.as.string->text, a.as.string->len) == 0;
    default:
        return a.as.refs == b.as.refs; /* the same object */
    }
}

/* Whether the digits d.ddd with the exponent are the text of the number. */
static bool reads_back(const char *digits, int count, int exponent, double x)
{
    char text[40];
    snprintf(text, sizeof text, "0.%.*se%d", count, digits, exponent + 1);
    return strtod(text, NULL) == x;
}

/* A number that is not whole, or a very large one, written as Tarn writes a
   float: the shortest decimal that reads back as the same number, with an
   exponent when it is very large or very small. */
static void show_float(double x, FILE *out)
{
    /* All the digits of the number, which are at most 767: d.ddde+xx. */
    char all[800], digits[20], higher[20];
    snprintf(all, sizeof all, "%.770e", fabs(x));
    int exponent = atoi(strchr(all, 'e') + 1);
    all[1] = all[0];
    const char *exact = all + 1; /* the digits without the point */

    /* The fewest digits will do. With a given number of them, the decimal
       just below the number is its first digits, and the one just above
       has the last of them one higher. If both read back, the nearer is
       taken, the higher if they are equally near. */
    int count = 0;
    for (bool found = false; !found && count < 17;) {
        count++;
        memcpy(digits, exact, count);
        memcpy(higher, exact, count);
        int carry = count - 1, higher_exponent = exponent;
        while (carry >= 0 && higher[carry] == '9')
            higher[carry--] = '0';
        if (carry >= 0) {
            higher[carry]++;
        } else {
            higher[0] = '1';
            higher_exponent++;
        }
        bool below = reads_back(digits, count, exponent, fabs(x));
        bool above = reads_back(higher, count, higher_exponent, fabs(x));
        if (above && (!below || exact[count] >= '5')) {
            memcpy(digits, higher, count);
            exponent = higher_exponent;
        }
        found = below || above;
    }

    if (x < 0)
        fputc('-', out);
    if (exponent < -4 || exponent >= 16) {
        fputc(digits[0], out);
        if (count > 1) {
            fputc('.', out);
            fwrite(digits + 1, 1, count - 1, out);
        }
        fprintf(out, "e%d", exponent);
    } else if (exponent >= 0) {
        int whole = exponent + 1;
        for (int i = 0; i < whole; i++)
            fputc(i < count ? digits[i] : '0', out);
        fputc('.', out);
        if (count > whole)
            fwrite(digits + whole, 1, count - whole, out);
        else
            fputc('0', out);
    } else {
        fputs("0.", out);
        for (int i = 0; i < -exponent - 1; i++)
            fputc('0', out);
        fwrite(digits, 1, count, out);
    }
}

static void show_number(double x, FILE *out)
{
    if (x != x)
        fputs("NaN", out);
    else if (x - x != 0)
        fputs(x > 0 ? "Infinity" : "-Infinity", out);
    else if (x == 0 && signbit(x))
        fputs("-0", out);
    else if (x == trunc(x) && fabs(x) < 1e15)
        fprintf(out, "%lld", (long long)x);
    else
        show_float(x, out);
}

static void show(struct value v, FILE *out)
{
    const struct token *name;
    switch (v.kind) {
    case V_NIL:
        fputs("nil", out);
        break;
    case V_BOOL:
        fputs(v.as.truth ? "true" : "false", out);
        break;
    case V_NUM:
        show_number(v.as.number, out);
        break;
    case V_NATIVE:
        fputs("<native fn>", out);
        break;
    case V_STR:
        fwrite(v.as.string->text, 1, v.as.string->len, out);
        break;
    case V_FUN:
        name = v.as.function->decl->name;
        fputs("<fn ", out);
        fwrite(name->text, 1, name->len, out);
        fputc('>', out);
        break;
    case V_CLASS:
        name = v.as.class->name;
        fwrite(name->text, 1, name->len, out);
        break;
    case V_INSTANCE:
        name = v.as.instance->of->name;
        fwrite(name->text, 1, name->len, out);
        fputs(" instance", out);
        break;
    }
}

/* The method of a class or of the nearest class above it that has one. */
static struct function *find_method(struct class *class, const char *name, long len)
{
    for (; class; class = class->parent) {
        struct value *method = table_get(&class->methods, name, len);
        if (method)
            return method->as.function;
    }
    return NULL;
}

/* The method with `this` bound: one more scope that holds the instance. */
static struct value bind(struct function *method, struct instance *instance)
{
    struct value *this = alloc(sizeof *this);
    *this = retain(object(V_INSTANCE, instance));
    struct env *scope = new_env(this, 1, method->closure);
    struct value bound = new_function(method->decl, scope, method->is_init);
    release_env(scope);
    return bound;
}

static struct value property(struct instance *instance, const struct token *name)
{
    struct value *field = table_get(&instance->fields, name->text, name->len);
    if (field)
        return retain(*field);
    struct function *method = find_method(instance->of, name->text, name->len);
    if (!method)
        fail_name(name, "Undefined property '", "'.");
    return bind(method, instance);
}

/* ---- Statements ---- */

/* A new variable of the scope. Takes over the reference to the value. */
static void define_variable(const struct token *name, struct value value, struct env *env)
{
    if (!env->parent) {
        table_set(&globals, name->text, name->len, value);
        return;
    }
    if (env->count == env->room) {
        env->room = env->room ? env->room * 2 : 4;
        env->values = grow(env->values, env->room * sizeof *env->values);
    }
    env->values[env->count++] = value;
}

/* The scope holds a function or a class that refers back to it. */
static void ring(struct env *env)
{
    if (env->parent) {
        env->refs++;
        push(&rings, env);
    }
}

static bool test(struct expr *condition, struct env *env)
{
    struct value v = eval(condition, env);
    bool yes = truthy(v);
    release(v);
    return yes;
}

/* Runs statements up to the first that returns; see `exec`. */
static bool exec_block(struct list *statements, struct env *env, struct value *result)
{
    for (long i = 0; i < statements->count; i++)
        if (exec(statements->items[i], env, result))
            return true;
    return false;
}

static void declare_class(struct stmt *s, struct env *env)
{
    struct class *class = zeroed(sizeof *class);
    class->refs = 1;
    class->name = s->token;
    /* Methods of a subclass see one more scope, which holds `super`. */
    struct env *scope = env;
    if (s->expr) {
        struct value parent = eval(s->expr, env);
        if (parent.kind != V_CLASS)
            fail(s->expr->token, "Superclass must be a class.");
        class->parent = parent.as.class;
        struct value *super = alloc(sizeof *super);
        *super = retain(parent);
        scope = new_env(super, 1, env);
    }
    for (long i = 0; i < s->list.count; i++) {
        struct fun_decl *method = s->list.items[i];
        struct value f = new_function(method, scope, is(method->name, "init"));
        table_set(&class->methods, method->name->text, method->name->len, f);
    }
    if (s->expr)
        release_env(scope);
    define_variable(s->token, object(V_CLASS, class), env);
    ring(env);
}

/* Runs a statement. True if it was a `return` or met one: the value
   returned is then in `*result`, and the caller owns it. */
static bool exec(struct stmt *s, struct env *env, struct value *result)
{
    switch (s->kind) {
    case S_EXPR:
        release(eval(s->expr, env));
        return false;
    case S_PRINT: {
        struct value v = eval(s->expr, env);
        show(v, stdout);
        fputc('\n', stdout);
        release(v);
        return false;
    }
    case S_VAR:
        define_variable(s->token, s->expr ? eval(s->expr, env) : nil, env);
        return false;
    case S_BLOCK: {
        struct env *scope = new_env(NULL, 0, env);
        bool returned = exec_block(&s->list, scope, result);
        release_env(scope);
        return returned;
    }
    case S_IF:
        if (test(s->expr, env))
            return exec(s->body, env, result);
        return s->otherwise ? exec(s->otherwise, env, result) : false;
    case S_WHILE:
        while (test(s->expr, env))
            if (exec(s->body, env, result))
                return true;
        return false;
    case S_FUN:
        define_variable(s->token, new_function(s->fun, env, false), env);
        ring(env);
        return false;
    case S_RETURN:
        *result = s->expr ? eval(s->expr, env) : nil;
        return true;
    case S_CLASS:
        declare_class(s, env);
        return false;
    }
    return false;
}

/* ---- Expressions ---- */

static struct value variable(const struct token *name, long id, struct env *env)
{
    long depth = place_depth[id];
    if (depth >= 0)
        return retain(outward(env, depth)->values[place_slot[id]]);
    struct value *global = table_get(&globals, name->text, name->len);
    if (!global)
        fail_name(name, "Undefined variable '", "'.");
    return retain(*global);
}

/* Takes over both operands. */
static struct value binary(struct value a, const struct token *op, struct value b)
{
    struct value result;
    switch (op->kind) {
    case T_EQUAL_EQUAL:
        result = truth(equal(a, b));
        break;
    case T_BANG_EQUAL:
        result = truth(!equal(a, b));
        break;
    case T_PLUS:
        if (a.kind == V_NUM && b.kind == V_NUM)
            return num(a.as.number + b.as.number);
        if (a.kind != V_STR || b.kind != V_STR)
            fail(op, "Operands must be two numbers or two strings.");
        struct string *joined = new_string(a.as.string->len + b.as.string->len);
        memcpy(joined->text, a.as.string->text, a.as.string->len);
        memcpy(joined->text + a.as.string->len, b.as.string->text, b.as.string->len);
        result = object(V_STR, joined);
        break;
    default: {
        if (a.kind != V_NUM || b.kind != V_NUM)
            fail(op, "Operands must be numbers.");
        double x = a.as.number, y = b.as.number;
        switch (op->kind) {
        case T_MINUS: return num(x - y);
        case T_STAR: return num(x * y);
        case T_SLASH: return num(x / y);
        case T_GREATER: return truth(x > y);
        case T_GREATER_EQUAL: return truth(x >= y);
        case T_LESS: return truth(x < y);
        case T_LESS_EQUAL: return truth(x <= y);
        default: abort(); /* no other token is a binary operator */
        }
    }
    }
    release(a);
    release(b);
    return result;
}

static void arity(long want, long got, const struct token *paren)
{
    if (want != got)
        fail(paren, "Expected %ld arguments but got %ld.", want, got);
}

/* Runs the body of a function. The arguments, which it takes over, are the
   first variables of the function's scope. */
static struct value invoke(struct function *f, struct value *args, long count,
                           const struct token *paren)
{
    if (calls >= MAX_DEPTH)
        fail(paren, "Stack overflow.");
    struct env *env = new_env(args, count, f->closure);
    struct value result = nil;
    calls++;
    exec_block(&f->decl->body, env, &result);
    calls--;
    release_env(env);
    if (f->is_init) {
        /* An initializer always returns its instance. */
        release(result);
        return retain(f->closure->values[0]);
    }
    return result;
}

/* Calls a value with arguments, which it takes over. */
static struct value call(struct value target, struct value *args, long count,
                         const struct token *paren)
{
    switch (target.kind) {
    case V_FUN:
        arity(target.as.function->decl->params.count, count, paren);
        return invoke(target.as.function, args, count, paren);
    case V_NATIVE: {
        arity(0, count, paren);
        struct timespec now;
        timespec_get(&now, TIME_UTC);
        long long ms = (long long)now.tv_sec * 1000 + now.tv_nsec / 1000000;
        return num((double)ms / 1000.0);
    }
    case V_CLASS: {
        struct instance *instance = zeroed(sizeof *instance);
        instance->refs = 1;
        instance->of = retain(target).as.class;
        struct function *init = find_method(instance->of, "init", 4);
        if (init) {
            arity(init->decl->params.count, count, paren);
            struct value bound = bind(init, instance);
            release(invoke(bound.as.function, args, count, paren));
            release(bound);
        } else {
            arity(0, count, paren);
        }
        return object(V_INSTANCE, instance);
    }
    default:
        fail(paren, "Can only call functions and classes.");
    }
}

static struct value eval(struct expr *e, struct env *env)
{
    switch (e->kind) {
    case E_NIL:
        return nil;
    case E_BOOL:
        return truth(e->as.truth);
    case E_NUM:
        return num(e->as.number);
    case E_STR:
        return retain(object(V_STR, e->as.string));
    case E_GROUPING:
        return eval(e->left, env);
    case E_VARIABLE:
    case E_THIS:
        return variable(e->token, e->id, env);
    case E_ASSIGN: {
        struct value v = eval(e->right, env);
        long depth = place_depth[e->id];
        struct value *variable;
        if (depth >= 0)
            variable = &outward(env, depth)->values[place_slot[e->id]];
        else if (!(variable = table_get(&globals, e->token->text, e->token->len)))
            fail_name(e->token, "Undefined variable '", "'.");
        struct value old = *variable;
        *variable = retain(v);
        release(old);
        return v;
    }
    case E_UNARY: {
        struct value v = eval(e->right, env);
        if (e->token->kind == T_BANG) {
            bool yes = truthy(v);
            release(v);
            return truth(!yes);
        }
        if (v.kind != V_NUM)
            fail(e->token, "Operand must be a number.");
        return num(-v.as.number);
    }
    case E_BINARY: {
        struct value a = eval(e->left, env);
        struct value b = eval(e->right, env);
        return binary(a, e->token, b);
    }
    case E_LOGICAL: {
        struct value a = eval(e->left, env);
        /* `or` stops at the first true value, `and` at the first false one. */
        if (truthy(a) == (e->token->kind == T_OR))
            return a;
        release(a);
        return eval(e->right, env);
    }
    case E_CALL: {
        struct value target = eval(e->left, env);
        long count = e->arguments.count;
        struct value *args = count > 0 ? alloc(count * sizeof *args) : NULL;
        for (long i = 0; i < count; i++)
            args[i] = eval(e->arguments.items[i], env);
        struct value result = call(target, args, count, e->token);
        release(target);
        return result;
    }
    case E_GET: {
        struct value target = eval(e->left, env);
        if (target.kind != V_INSTANCE)
            fail(e->token, "Only instances have properties.");
        struct value v = property(target.as.instance, e->token);
        release(target);
        return v;
    }
    case E_SET: {
        struct value target = eval(e->left, env);
        if (target.kind != V_INSTANCE)
            fail(e->token, "Only instances have fields.");
        struct value v = eval(e->right, env);
        table_set(&target.as.instance->fields, e->token->text, e->token->len, retain(v));
        release(target);
        return v;
    }
    case E_SUPER: {
        /* `super` lives one scope outside `this`. */
        long depth = place_depth[e->id];
        struct class *class = outward(env, depth)->values[0].as.class;
        struct instance *instance = outward(env, depth - 1)->values[0].as.instance;
        const struct token *name = e->as.method;
        struct function *method = find_method(class, name->text, name->len);
        if (!method)
            fail_name(name, "Undefined property '", "'.");
        return bind(method, instance);
    }
    }
    return nil;
}

static void run(struct list *program)
{
    struct env *root = new_env(NULL, 0, NULL);
    struct value ignored = nil;
    table_set(&globals, "clock", 5, (struct value){V_NATIVE, {.native = "clock"}});
    for (long i = 0; i < program->count; i++)
        exec(program->items[i], root, &ignored);

    for (long i = 0; i < rings.count; i++) {
        struct env *env = rings.items[i];
        while (env->count > 0)
            release(env->values[--env->count]);
    }
    for (long i = 0; i < rings.count; i++)
        release_env(rings.items[i]);
    rings.count = 0;
    free_table(&globals);
    release_env(root);
}

/* ---- The program ---- */

/* Why a file could not be read, in the words of Tarn (`reason` in
   std/world.tarn, which has them by number). */
static const char *reason(int code)
{
    static char other[32];
    switch (code) {
    case EPERM: return "operation not permitted";
    case ENOENT: return "no such file or directory";
    case E2BIG: return "argument list too long";
    case ENOEXEC: return "not a program";
    case EAGAIN: return "try again";
    case EACCES: return "permission denied";
    case EEXIST: return "already exists";
    case EXDEV: return "symbolic link leaves the sandbox";
    case ENOTDIR: return "not a directory";
    case EISDIR: return "is a directory";
    case ENOSPC: return "no space left";
    case EROFS: return "read-only file system";
    case ENAMETOOLONG: return "name too long";
    case ENOSYS: return "not supported by this system";
    case ENOTEMPTY: return "directory not empty";
    case ELOOP: return "too many symbolic links";
    default:
        snprintf(other, sizeof other, "error %d", code);
        return other;
    }
}

/* Reads a whole file into `source`. False, with `errno` set, if it cannot. */
static bool read_source(const char *path)
{
    FILE *f = fopen(path, "rb");
    if (!f)
        return false;
    size_t room = 1 << 16, used = 0, n;
    char *text = alloc(room);
    while ((n = fread(text + used, 1, room - used, f)) > 0) {
        used += n;
        if (used == room)
            text = grow(text, room *= 2);
    }
    if (ferror(f)) {
        int code = errno;
        fclose(f);
        errno = code;
        return false;
    }
    fclose(f);
    source = text;
    length = (long)used;
    return true;
}

static int lox(int argc, char **argv)
{
    static struct list program;
    if (argc != 2) {
        fputs("usage: lox SCRIPT\n", stderr);
        return 64;
    }
    if (!read_source(argv[1])) {
        fprintf(stderr, "%s: %s\n", argv[1], reason(errno));
        return 66;
    }
    scan();
    parse(&program);
    if (errors > 0)
        return 65;
    resolve(&program);
    if (errors > 0)
        return 65;
    run(&program);
    return 0;
}

/* ---- The stack ----

   A Lox call is several calls here, and the parser calls itself for every
   parenthesis: the 8 MiB of stack that a process starts with are used up by
   scripts that the Tarn program runs. That one has 1 GiB, mapped and not
   reserved, so that only the pages it touches are memory in use
   (runtime/src/os.rs), and this one gets the same. It stays one thread, as
   a Tarn program is. */

#define STACK ((size_t)1 << 30)
#define SMALLEST_STACK ((size_t)8 << 20)

/* What `main` hands to `on_stack` and gets back from it. */
static int argument_count;
static char **arguments;
static int status;
/* Where `main` goes on when `on_stack` is done, and where that one runs. */
static ucontext_t here, there;

static void on_stack(void)
{
    status = lox(argument_count, arguments);
}

static void *map_stack(size_t size)
{
    return mmap(NULL, size, PROT_READ | PROT_WRITE,
                MAP_PRIVATE | MAP_ANONYMOUS | MAP_NORESERVE | MAP_STACK, -1, 0);
}

int main(int argc, char **argv)
{
#ifdef __SANITIZE_ADDRESS__
    /* AddressSanitizer does not follow a program to a stack of its own
       (it says so in every run): built with it, this one stays where it is. */
    return lox(argc, argv);
#endif
    argument_count = argc;
    arguments = argv;
    if (getcontext(&there) != 0) {
        perror("getcontext");
        return 1;
    }
    /* As much as there is, down to what the process has anyway. */
    size_t size = STACK;
    char *stack = map_stack(size);
    while (stack == MAP_FAILED && size > SMALLEST_STACK) {
        size /= 2;
        stack = map_stack(size);
    }
    if (stack == MAP_FAILED) {
        fputs("out of memory\n", stderr);
        return 1;
    }
    /* Running off its end is a fault, as on the first stack, and not a
       write into what happens to lie below. */
    mprotect(stack, (size_t)sysconf(_SC_PAGESIZE), PROT_NONE);
    there.uc_stack.ss_sp = stack;
    there.uc_stack.ss_size = size;
    there.uc_link = &here;
    makecontext(&there, on_stack, 0);
    if (swapcontext(&here, &there) != 0) {
        perror("swapcontext");
        return 1;
    }
    return status;
}
