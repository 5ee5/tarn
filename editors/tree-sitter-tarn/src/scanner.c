// The one thing in Tarn that a context-free grammar cannot say: which
// newlines count (docs/SPEC.md, 1.6).
//
// A newline ends a statement unless the line goes on. Two of the three
// rules need no code here: the parser asks for a newline token only in
// places where a statement, a field, a variant or a match arm may end, which
// is never inside `(` or `[` and never after a token that leaves an
// expression unfinished. The third rule does: a newline is ignored when the
// next line starts with a token that cannot start a statement, such as `.`
// in a chain of method calls.

#include "tree_sitter/parser.h"

#include <stdbool.h>
#include <stdint.h>

enum TokenType {
  NEWLINE,
  ERROR_SENTINEL,
};

void *tree_sitter_tarn_external_scanner_create(void) { return NULL; }

void tree_sitter_tarn_external_scanner_destroy(void *payload) { (void)payload; }

unsigned tree_sitter_tarn_external_scanner_serialize(void *payload, char *buffer) {
  (void)payload;
  (void)buffer;
  return 0;
}

void tree_sitter_tarn_external_scanner_deserialize(void *payload, const char *buffer,
                                                   unsigned length) {
  (void)payload;
  (void)buffer;
  (void)length;
}

static bool is_name_char(int32_t c) {
  return (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') || (c >= '0' && c <= '9') || c == '_';
}

// True if the text at the cursor is `word` and the word ends there.
static bool at_word(TSLexer *lexer, const char *word) {
  for (const char *p = word; *p; p++) {
    if (lexer->lookahead != (int32_t)*p) {
      return false;
    }
    lexer->advance(lexer, false);
  }
  return !is_name_char(lexer->lookahead);
}

// True if the token at the cursor cannot start a statement, so that the
// line it starts continues the one before.
static bool continues(TSLexer *lexer) {
  int32_t c = lexer->lookahead;
  switch (c) {
    case '.':
    case '?':
    case '<':
    case '>':
    case '&':
    case '|':
    case '^':
      return true;
    case '+':
    case '*':
    case '%':
    case '/':
      // `+=` and its kin start no line of working code, but they are not
      // operators between two values either.
      lexer->advance(lexer, false);
      return lexer->lookahead != '=';
    case '=':
      lexer->advance(lexer, false);
      return lexer->lookahead == '=' || lexer->lookahead == '>';
    case '!':
      lexer->advance(lexer, false);
      return lexer->lookahead == '=';
    case '-':
      // A line that starts with `-` is a new statement; `->` is not.
      lexer->advance(lexer, false);
      return lexer->lookahead == '>';
    case 'e':
      return at_word(lexer, "else");
    case 'a':
      return at_word(lexer, "and");
    case 'o':
      return at_word(lexer, "or");
    default:
      return false;
  }
}

bool tree_sitter_tarn_external_scanner_scan(void *payload, TSLexer *lexer,
                                            const bool *valid_symbols) {
  (void)payload;
  // While the parser recovers from an error it accepts anything; a newline
  // made up then would only confuse it further.
  if (valid_symbols[ERROR_SENTINEL] || !valid_symbols[NEWLINE]) {
    return false;
  }
  while (lexer->lookahead == ' ' || lexer->lookahead == '\t' || lexer->lookahead == '\r') {
    lexer->advance(lexer, true);
  }
  if (lexer->lookahead != '\n') {
    return false;
  }
  lexer->advance(lexer, false);
  lexer->mark_end(lexer);
  // Look past blank lines and comments for the next token.
  for (;;) {
    int32_t c = lexer->lookahead;
    if (c == ' ' || c == '\t' || c == '\r' || c == '\n') {
      lexer->advance(lexer, false);
    } else if (c == '/') {
      lexer->advance(lexer, false);
      if (lexer->lookahead != '/') {
        // A lone `/` is division (and `/=` is not): the line goes on.
        if (lexer->lookahead != '=') {
          return false;
        }
        break;
      }
      while (lexer->lookahead != '\n' && !lexer->eof(lexer)) {
        lexer->advance(lexer, false);
      }
    } else {
      if (continues(lexer)) {
        return false;
      }
      break;
    }
    if (lexer->eof(lexer)) {
      break;
    }
  }
  lexer->result_symbol = NEWLINE;
  return true;
}
