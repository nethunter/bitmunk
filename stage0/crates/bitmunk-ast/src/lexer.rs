use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::token::{Span, TaggedStrSegment, Token, TokenKind};

#[derive(Debug, Clone, PartialEq, Error, Serialize, Deserialize)]
pub enum LexError {
    #[error("{message} at {line}:{col}", line = .span.line, col = .span.col)]
    ProseCommentBanned { span: Span, message: String },
    #[error("unterminated string literal at {line}:{col}", line = .span.line, col = .span.col)]
    UnterminatedString { span: Span },
    #[error("unterminated char literal at {line}:{col}", line = .span.line, col = .span.col)]
    UnterminatedChar { span: Span },
    #[error("invalid escape sequence '\\{ch}' at {line}:{col}", line = .span.line, col = .span.col)]
    InvalidEscape { span: Span, ch: char },
    #[error("invalid numeric literal '{text}' at {line}:{col}", line = .span.line, col = .span.col)]
    InvalidNumber { span: Span, text: String },
    #[error("invalid duration literal '{text}' at {line}:{col}", line = .span.line, col = .span.col)]
    InvalidDuration { span: Span, text: String },
    #[error("unexpected character '{ch}' at {line}:{col}", line = .span.line, col = .span.col)]
    UnexpectedChar { span: Span, ch: char },
    #[error("unterminated interpolation in tagged string at {line}:{col}", line = .span.line, col = .span.col)]
    UnterminatedInterpolation { span: Span },
}

pub struct Lexer<'a> {
    src: &'a str,
    file_id: u32,
    base_offset: usize,
    pos: usize,
    line: u32,
    col: u32,
}

impl<'a> Lexer<'a> {
    pub fn new(src: &'a str, file_id: u32) -> Self {
        Self {
            src,
            file_id,
            base_offset: 0,
            pos: 0,
            line: 1,
            col: 1,
        }
    }

    /// Create a lexer starting at a non-zero offset/line/col inside a parent file (used for tagged string interpolation).
    pub fn with_offset(src: &'a str, file_id: u32, base_offset: usize, line: u32, col: u32) -> Self {
        Self {
            src,
            file_id,
            base_offset,
            pos: 0,
            line,
            col,
        }
    }

    #[inline]
    fn make_span(&self, start: usize, end: usize, line: u32, col: u32) -> Span {
        Span::new(
            self.file_id,
            self.base_offset + start,
            self.base_offset + end,
            line,
            col,
        )
    }

    pub fn tokenize(mut self) -> Result<Vec<Token>, LexError> {
        let mut tokens = Vec::new();
        loop {
            self.skip_whitespace();
            let start = self.pos;
            let line = self.line;
            let col = self.col;

            let Some(ch) = self.peek() else {
                tokens.push(Token {
                    kind: TokenKind::Eof,
                    span: self.make_span(start, start, line, col),
                });
                break;
            };

            if ch == '/' {
                if self.peek_next() == Some('/') {
                    let end = self.src.len().min(start + 2);
                    return Err(LexError::ProseCommentBanned {
                        span: self.make_span( start, end, line, col),
                        message: "prose comments (`//`) are banned in Bitmunk; use structured attributes like @intent(\"...\") or @desc(\"...\") instead".to_string(),
                    });
                }
                if self.peek_next() == Some('*') {
                    let end = self.src.len().min(start + 2);
                    return Err(LexError::ProseCommentBanned {
                        span: self.make_span( start, end, line, col),
                        message: "prose comments (`/* ... */`) are banned in Bitmunk; use structured attributes like @intent(\"...\") or @desc(\"...\") instead".to_string(),
                    });
                }
            }

            let kind = match ch {
                '"' => self.lex_string(start, line, col)?,
                '\'' => self.lex_char(start, line, col)?,
                '0'..='9' => self.lex_number(start, line, col)?,
                c if is_ident_start(c) => self.lex_ident_or_tagged(start, line, col)?,
                '-' => {
                    self.bump();
                    if self.peek() == Some('>') {
                        self.bump();
                        TokenKind::Arrow
                    } else {
                        TokenKind::Minus
                    }
                }
                '=' => {
                    self.bump();
                    if self.peek() == Some('=') {
                        self.bump();
                        TokenKind::EqEq
                    } else if self.peek() == Some('>') {
                        self.bump();
                        TokenKind::FatArrow
                    } else {
                        TokenKind::Eq
                    }
                }
                ':' => {
                    self.bump();
                    if self.peek() == Some(':') {
                        self.bump();
                        TokenKind::ColonColon
                    } else {
                        TokenKind::Colon
                    }
                }
                '.' => {
                    self.bump();
                    if self.peek() == Some('.') {
                        self.bump();
                        TokenKind::DotDot
                    } else {
                        TokenKind::Dot
                    }
                }
                '!' => {
                    self.bump();
                    if self.peek() == Some('=') {
                        self.bump();
                        TokenKind::BangEq
                    } else {
                        TokenKind::Bang
                    }
                }
                '<' => {
                    self.bump();
                    if self.peek() == Some('=') {
                        self.bump();
                        TokenKind::LtEq
                    } else {
                        TokenKind::Lt
                    }
                }
                '>' => {
                    self.bump();
                    if self.peek() == Some('=') {
                        self.bump();
                        TokenKind::GtEq
                    } else {
                        TokenKind::Gt
                    }
                }
                '&' => {
                    self.bump();
                    if self.peek() == Some('&') {
                        self.bump();
                        TokenKind::AndAnd
                    } else {
                        TokenKind::Amp
                    }
                }
                '|' => {
                    self.bump();
                    if self.peek() == Some('|') {
                        self.bump();
                        TokenKind::OrOr
                    } else {
                        TokenKind::Pipe
                    }
                }
                '?' => {
                    self.bump();
                    TokenKind::Question
                }
                '@' => {
                    self.bump();
                    TokenKind::At
                }
                ',' => {
                    self.bump();
                    TokenKind::Comma
                }
                ';' => {
                    self.bump();
                    TokenKind::Semi
                }
                '(' => {
                    self.bump();
                    TokenKind::LParen
                }
                ')' => {
                    self.bump();
                    TokenKind::RParen
                }
                '{' => {
                    self.bump();
                    TokenKind::LBrace
                }
                '}' => {
                    self.bump();
                    TokenKind::RBrace
                }
                '[' => {
                    self.bump();
                    TokenKind::LBracket
                }
                ']' => {
                    self.bump();
                    TokenKind::RBracket
                }
                '+' => {
                    self.bump();
                    TokenKind::Plus
                }
                '*' => {
                    self.bump();
                    TokenKind::Star
                }
                '/' => {
                    self.bump();
                    TokenKind::Slash
                }
                '%' => {
                    self.bump();
                    TokenKind::Percent
                }
                other => {
                    self.bump();
                    return Err(LexError::UnexpectedChar {
                        span: self.make_span( start, self.pos, line, col),
                        ch: other,
                    });
                }
            };

            let end = self.pos;
            tokens.push(Token {
                kind,
                span: self.make_span( start, end, line, col),
            });
        }
        Ok(tokens)
    }

    fn peek(&self) -> Option<char> {
        self.src[self.pos..].chars().next()
    }

    fn peek_next(&self) -> Option<char> {
        let mut it = self.src[self.pos..].chars();
        it.next()?;
        it.next()
    }

    fn bump(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.pos += ch.len_utf8();
        if ch == '\n' {
            self.line += 1;
            self.col = 1;
        } else {
            self.col += 1;
        }
        Some(ch)
    }

    fn skip_whitespace(&mut self) {
        while let Some(ch) = self.peek() {
            if ch.is_whitespace() {
                self.bump();
            } else {
                break;
            }
        }
    }

    fn lex_escape(&mut self) -> Result<char, LexError> {
        let esc_start = self.pos;
        let esc_line = self.line;
        let esc_col = self.col;
        let Some(ch) = self.bump() else {
            return Err(LexError::UnterminatedString {
                span: self.make_span( esc_start, self.pos, esc_line, esc_col),
            });
        };
        match ch {
            'n' => Ok('\n'),
            'r' => Ok('\r'),
            't' => Ok('\t'),
            '0' => Ok('\0'),
            '\\' => Ok('\\'),
            '"' => Ok('"'),
            '\'' => Ok('\''),
            '{' => Ok('{'),
            '}' => Ok('}'),
            'u' => {
                if self.bump() != Some('{') {
                    return Err(LexError::InvalidEscape {
                        span: self.make_span( esc_start, self.pos, esc_line, esc_col),
                        ch: 'u',
                    });
                }
                let hex_start = self.pos;
                while let Some(c) = self.peek() {
                    if c == '}' {
                        break;
                    }
                    self.bump();
                }
                let hex = &self.src[hex_start..self.pos];
                if self.bump() != Some('}') {
                    return Err(LexError::InvalidEscape {
                        span: self.make_span( esc_start, self.pos, esc_line, esc_col),
                        ch: 'u',
                    });
                }
                let code = u32::from_str_radix(hex, 16).map_err(|_| LexError::InvalidEscape {
                    span: self.make_span( esc_start, self.pos, esc_line, esc_col),
                    ch: 'u',
                })?;
                char::from_u32(code).ok_or(LexError::InvalidEscape {
                    span: self.make_span( esc_start, self.pos, esc_line, esc_col),
                    ch: 'u',
                })
            }
            other => Err(LexError::InvalidEscape {
                span: self.make_span( esc_start, self.pos, esc_line, esc_col),
                ch: other,
            }),
        }
    }

    fn lex_string(&mut self, start: usize, line: u32, col: u32) -> Result<TokenKind, LexError> {
        self.bump();
        let mut out = String::new();
        loop {
            let Some(ch) = self.bump() else {
                return Err(LexError::UnterminatedString {
                    span: self.make_span( start, self.pos, line, col),
                });
            };
            match ch {
                '"' => return Ok(TokenKind::StrLit(out)),
                '\\' => out.push(self.lex_escape()?),
                other => out.push(other),
            }
        }
    }

    fn lex_tagged_string(
        &mut self,
        tag: String,
        start: usize,
        line: u32,
        col: u32,
    ) -> Result<TokenKind, LexError> {
        self.bump();
        let mut segments = Vec::new();
        let mut lit_buf = String::new();

        loop {
            let Some(ch) = self.bump() else {
                return Err(LexError::UnterminatedString {
                    span: self.make_span( start, self.pos, line, col),
                });
            };
            match ch {
                '"' => {
                    if !lit_buf.is_empty() || segments.is_empty() {
                        segments.push(TaggedStrSegment::Lit(lit_buf));
                    }
                    return Ok(TokenKind::TaggedStr { tag, segments });
                }
                '\\' => lit_buf.push(self.lex_escape()?),
                '{' => {
                    if !lit_buf.is_empty() {
                        segments.push(TaggedStrSegment::Lit(std::mem::take(&mut lit_buf)));
                    }
                    let expr_offset = self.pos;
                    let expr_line = self.line;
                    let expr_col = self.col;
                    let mut depth = 1usize;
                    let mut in_str = false;
                    let mut in_chr = false;
                    let mut escaped = false;
                    let mut expr_end = expr_offset;
                    let mut closed = false;

                    while let Some(c) = self.bump() {
                        if in_str {
                            if escaped {
                                escaped = false;
                            } else if c == '\\' {
                                escaped = true;
                            } else if c == '"' {
                                in_str = false;
                            }
                            continue;
                        }
                        if in_chr {
                            if escaped {
                                escaped = false;
                            } else if c == '\\' {
                                escaped = true;
                            } else if c == '\'' {
                                in_chr = false;
                            }
                            continue;
                        }
                        match c {
                            '"' => in_str = true,
                            '\'' => in_chr = true,
                            '{' => depth += 1,
                            '}' => {
                                depth -= 1;
                                if depth == 0 {
                                    expr_end = self.pos - 1;
                                    closed = true;
                                    break;
                                }
                            }
                            _ => {}
                        }
                    }

                    if !closed {
                        return Err(LexError::UnterminatedInterpolation {
                            span: self.make_span( expr_offset, self.pos, expr_line, expr_col),
                        });
                    }

                    segments.push(TaggedStrSegment::ExprSrc {
                        src: self.src[expr_offset..expr_end].to_string(),
                        offset: expr_offset,
                        line: expr_line,
                        col: expr_col,
                    });
                }
                other => lit_buf.push(other),
            }
        }
    }

    fn lex_char(&mut self, start: usize, line: u32, col: u32) -> Result<TokenKind, LexError> {
        self.bump();
        let Some(first) = self.bump() else {
            return Err(LexError::UnterminatedChar {
                span: self.make_span( start, self.pos, line, col),
            });
        };
        let value = if first == '\\' {
            self.lex_escape()?
        } else if first == '\'' {
            return Err(LexError::UnterminatedChar {
                span: self.make_span( start, self.pos, line, col),
            });
        } else {
            first
        };
        if self.bump() != Some('\'') {
            return Err(LexError::UnterminatedChar {
                span: self.make_span( start, self.pos, line, col),
            });
        }
        Ok(TokenKind::CharLit(value))
    }

    fn lex_number(&mut self, start: usize, line: u32, col: u32) -> Result<TokenKind, LexError> {
        let mut raw = String::new();
        let mut is_float = false;

        while let Some(c) = self.peek() {
            if c.is_ascii_digit() {
                raw.push(c);
                self.bump();
            } else if c == '_' {
                self.bump();
            } else {
                break;
            }
        }

        if self.peek() == Some('.') && matches!(self.peek_next(), Some('0'..='9')) {
            is_float = true;
            raw.push('.');
            self.bump();
            while let Some(c) = self.peek() {
                if c.is_ascii_digit() {
                    raw.push(c);
                    self.bump();
                } else if c == '_' {
                    self.bump();
                } else {
                    break;
                }
            }
        }

        // Check suffix: `d` (decimal) or duration unit (`ns`, `us`, `ms`, `s`, `m`, `h`)
        if let Some(c) = self.peek() {
            if is_ident_start(c) {
                let suffix_start = self.pos;
                while let Some(sc) = self.peek() {
                    if is_ident_continue(sc) {
                        self.bump();
                    } else {
                        break;
                    }
                }
                let suffix = &self.src[suffix_start..self.pos];
                let span = self.make_span( start, self.pos, line, col);

                if suffix == "d" {
                    return Ok(TokenKind::DecimalLit(raw));
                }

                if !is_float {
                    let mult: Option<i64> = match suffix {
                        "ns" => Some(1),
                        "us" => Some(1_000),
                        "ms" => Some(1_000_000),
                        "s" => Some(1_000_000_000),
                        "m" => Some(60_000_000_000),
                        "h" => Some(3_600_000_000_000),
                        _ => None,
                    };
                    if let Some(m) = mult {
                        let base: i64 = raw.parse().map_err(|_| LexError::InvalidDuration {
                            span,
                            text: format!("{raw}{suffix}"),
                        })?;
                        let nanos = base.checked_mul(m).ok_or_else(|| LexError::InvalidDuration {
                            span,
                            text: format!("{raw}{suffix}"),
                        })?;
                        return Ok(TokenKind::DurationLit(nanos));
                    }
                }

                // Scientific notation for floats like `1e10` or `1.5e-3`
                if (suffix.starts_with('e') || suffix.starts_with('E')) && suffix.len() >= 2 {
                    let exp_part = &suffix[1..];
                    if exp_part.chars().all(|ec| ec.is_ascii_digit()) {
                        let text = format!("{raw}{suffix}");
                        let val = text.parse::<f64>().map_err(|_| LexError::InvalidNumber {
                            span,
                            text: text.clone(),
                        })?;
                        return Ok(TokenKind::FloatLit(val));
                    }
                }

                return Err(LexError::InvalidNumber {
                    span,
                    text: format!("{raw}{suffix}"),
                });
            }
        }

        let span = self.make_span(start, self.pos, line, col);
        if is_float {
            let val = raw.parse::<f64>().map_err(|_| LexError::InvalidNumber {
                span,
                text: raw.clone(),
            })?;
            Ok(TokenKind::FloatLit(val))
        } else {
            let val = raw.parse::<i128>().map_err(|_| LexError::InvalidNumber {
                span,
                text: raw.clone(),
            })?;
            Ok(TokenKind::IntLit(val))
        }
    }

    fn lex_ident_or_tagged(
        &mut self,
        start: usize,
        line: u32,
        col: u32,
    ) -> Result<TokenKind, LexError> {
        while let Some(c) = self.peek() {
            if is_ident_continue(c) {
                self.bump();
            } else {
                break;
            }
        }
        let word = &self.src[start..self.pos];
        if let Some(kw) = TokenKind::keyword_from_str(word) {
            return Ok(kw);
        }
        if self.peek() == Some('"') {
            return self.lex_tagged_string(word.to_string(), start, line, col);
        }
        Ok(TokenKind::Ident(word.to_string()))
    }
}

fn is_ident_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_'
}

fn is_ident_continue(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

pub fn lex(src: &str, file_id: u32) -> Result<Vec<Token>, LexError> {
    Lexer::new(src, file_id).tokenize()
}
