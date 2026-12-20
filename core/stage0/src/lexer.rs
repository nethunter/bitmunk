#[derive(Debug, Clone, PartialEq)]
pub enum TokenKind {
    // Bootstrap subset keywords
    Module,
    Import,
    Uses,
    Pub,
    Struct,
    Enum,
    Fn,
    Let,
    Var,
    Mut,
    Return,
    Yield,
    If,
    Else,
    Match,
    While,
    Break,
    Continue,
    Test,
    True,
    False,

    // Identifiers and literals
    Ident(String),
    IntLit(i64),
    StrLit(String),

    // Multi-char operators & punctuation
    Arrow,      // ->
    FatArrow,   // =>
    ColonColon, // ::
    EqEq,       // ==
    BangEq,     // !=
    LtEq,       // <=
    GtEq,       // >=
    AndAnd,     // &&
    OrOr,       // ||

    // Single-char operators & punctuation
    At,       // @
    Dot,      // .
    Comma,    // ,
    Colon,    // :
    Semi,     // ;
    LParen,   // (
    RParen,   // )
    LBrace,   // {
    RBrace,   // }
    LBracket, // [
    RBracket, // ]
    Bang,     // !
    Plus,     // +
    Minus,    // -
    Star,     // *
    Slash,    // /
    Percent,  // %
    Eq,       // =
    Lt,       // <
    Gt,       // >

    Eof,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub kind: TokenKind,
    pub line: u32,
    pub col: u32,
}

pub fn lex(src: &str, file: &str) -> Result<Vec<Token>, String> {
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut pos = 0usize;
    let mut line = 1u32;
    let mut col = 1u32;
    let mut out = Vec::new();

    while pos < len {
        // Skip ASCII whitespace
        while pos < len && bytes[pos].is_ascii_whitespace() {
            if bytes[pos] == b'\n' {
                line += 1;
                col = 1;
            } else {
                col += 1;
            }
            pos += 1;
        }
        if pos >= len {
            break;
        }

        let start_line = line;
        let start_col = col;
        let b = bytes[pos];

        // Ban prose comments
        if b == b'/' && pos + 1 < len && (bytes[pos + 1] == b'/' || bytes[pos + 1] == b'*') {
            return Err(format!(
                "{file}:{start_line}:{start_col}: prose comments are banned in Bitmunk; use @intent/@desc"
            ));
        }

        // String literal (UTF-8 aware)
        if b == b'"' {
            pos += 1;
            col += 1;
            let mut s = String::new();
            let mut closed = false;
            while pos < len {
                let ch = src[pos..].chars().next().unwrap();
                pos += ch.len_utf8();
                if ch == '\n' {
                    line += 1;
                    col = 1;
                } else {
                    col += 1;
                }
                if ch == '"' {
                    closed = true;
                    break;
                }
                if ch == '\\' {
                    if pos >= len {
                        return Err(format!("{file}:{start_line}:{start_col}: unterminated escape"));
                    }
                    let esc = src[pos..].chars().next().unwrap();
                    pos += esc.len_utf8();
                    col += 1;
                    let decoded = match esc {
                        'n' => '\n',
                        'r' => '\r',
                        't' => '\t',
                        '0' => '\0',
                        '\\' => '\\',
                        '"' => '"',
                        '\'' => '\'',
                        '{' => '{',
                        '}' => '}',
                        other => {
                            return Err(format!(
                                "{file}:{line}:{col}: invalid escape sequence '\\{other}'"
                            ))
                        }
                    };
                    s.push(decoded);
                } else {
                    s.push(ch);
                }
            }
            if !closed {
                return Err(format!(
                    "{file}:{start_line}:{start_col}: unterminated string literal"
                ));
            }
            out.push(Token {
                kind: TokenKind::StrLit(s),
                line: start_line,
                col: start_col,
            });
            continue;
        }

        // Integer literal
        if b.is_ascii_digit() {
            let mut raw = String::new();
            while pos < len && (bytes[pos].is_ascii_digit() || bytes[pos] == b'_') {
                if bytes[pos] != b'_' {
                    raw.push(bytes[pos] as char);
                }
                pos += 1;
                col += 1;
            }
            let val = raw.parse::<i64>().map_err(|e| {
                format!("{file}:{start_line}:{start_col}: invalid integer literal `{raw}`: {e}")
            })?;
            out.push(Token {
                kind: TokenKind::IntLit(val),
                line: start_line,
                col: start_col,
            });
            continue;
        }

        // Identifier or keyword
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = pos;
            while pos < len && (bytes[pos].is_ascii_alphanumeric() || bytes[pos] == b'_') {
                pos += 1;
                col += 1;
            }
            let word = &src[start..pos];
            let kind = match word {
                "module" => TokenKind::Module,
                "import" => TokenKind::Import,
                "uses" => TokenKind::Uses,
                "pub" => TokenKind::Pub,
                "struct" => TokenKind::Struct,
                "enum" => TokenKind::Enum,
                "fn" => TokenKind::Fn,
                "let" => TokenKind::Let,
                "var" => TokenKind::Var,
                "mut" => TokenKind::Mut,
                "return" => TokenKind::Return,
                "yield" => TokenKind::Yield,
                "if" => TokenKind::If,
                "else" => TokenKind::Else,
                "match" => TokenKind::Match,
                "while" => TokenKind::While,
                "break" => TokenKind::Break,
                "continue" => TokenKind::Continue,
                "test" => TokenKind::Test,
                "true" => TokenKind::True,
                "false" => TokenKind::False,
                _ => TokenKind::Ident(word.to_string()),
            };
            out.push(Token {
                kind,
                line: start_line,
                col: start_col,
            });
            continue;
        }

        // Two-char and one-char operators/punctuation
        let next = if pos + 1 < len { bytes[pos + 1] } else { 0 };
        if b == b':' && next == b':' {
            return Err(format!(
                "{file}:{start_line}:{start_col}: Rust '::' is not supported; use '.'"
            ));
        }
        let (kind, adv) = match (b, next) {
            (b'-', b'>') => (TokenKind::Arrow, 2),
            (b'=', b'>') => (TokenKind::FatArrow, 2),
            (b'=', b'=') => (TokenKind::EqEq, 2),
            (b'!', b'=') => (TokenKind::BangEq, 2),
            (b'<', b'=') => (TokenKind::LtEq, 2),
            (b'>', b'=') => (TokenKind::GtEq, 2),
            (b'&', b'&') => (TokenKind::AndAnd, 2),
            (b'|', b'|') => (TokenKind::OrOr, 2),
            (b'@', _) => (TokenKind::At, 1),
            (b'.', _) => (TokenKind::Dot, 1),
            (b',', _) => (TokenKind::Comma, 1),
            (b':', _) => (TokenKind::Colon, 1),
            (b';', _) => (TokenKind::Semi, 1),
            (b'(', _) => (TokenKind::LParen, 1),
            (b')', _) => (TokenKind::RParen, 1),
            (b'{', _) => (TokenKind::LBrace, 1),
            (b'}', _) => (TokenKind::RBrace, 1),
            (b'[', _) => (TokenKind::LBracket, 1),
            (b']', _) => (TokenKind::RBracket, 1),
            (b'!', _) => (TokenKind::Bang, 1),
            (b'+', _) => (TokenKind::Plus, 1),
            (b'-', _) => (TokenKind::Minus, 1),
            (b'*', _) => (TokenKind::Star, 1),
            (b'/', _) => (TokenKind::Slash, 1),
            (b'%', _) => (TokenKind::Percent, 1),
            (b'=', _) => (TokenKind::Eq, 1),
            (b'<', _) => (TokenKind::Lt, 1),
            (b'>', _) => (TokenKind::Gt, 1),
            _ => {
                // Skip non-ASCII/unknown punctuation inside skipped test blocks only if lexing failed?
                // Keep strict error for real source outside skipped blocks.
                let ch = src[pos..].chars().next().unwrap_or('?');
                return Err(format!(
                    "{file}:{start_line}:{start_col}: unexpected character '{ch}'"
                ));
            }
        };
        pos += adv;
        col += adv as u32;
        out.push(Token {
            kind,
            line: start_line,
            col: start_col,
        });
    }

    out.push(Token {
        kind: TokenKind::Eof,
        line,
        col,
    });
    Ok(out)
}
