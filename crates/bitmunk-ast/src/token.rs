use serde::{Deserialize, Serialize};

/// Byte-offset source span with 1-based line and column of the start position.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct Span {
    pub file_id: u32,
    pub start: usize,
    pub end: usize,
    pub line: u32,
    pub col: u32,
}

impl Span {
    pub fn new(file_id: u32, start: usize, end: usize, line: u32, col: u32) -> Self {
        Self {
            file_id,
            start,
            end,
            line,
            col,
        }
    }

    pub fn merge(self, other: Span) -> Span {
        Span {
            file_id: self.file_id,
            start: self.start.min(other.start),
            end: self.end.max(other.end),
            line: if self.start <= other.start {
                self.line
            } else {
                other.line
            },
            col: if self.start <= other.start {
                self.col
            } else {
                other.col
            },
        }
    }
}

/// Segment inside a tagged interpolated string literal such as `sql"SELECT * FROM t WHERE id = {id}"`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum TaggedStrSegment {
    /// Raw literal text chunk (escape sequences already decoded).
    Lit(String),
    /// Raw expression source inside `{ ... }` with its starting offset/line/col in the original file.
    ExprSrc {
        src: String,
        offset: usize,
        line: u32,
        col: u32,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum TokenKind {
    // Keywords
    Module,
    Import,
    Uses,
    Pub,
    Type,
    Where,
    Struct,
    Enum,
    Trait,
    Impl,
    Fn,
    Requires,
    Ensures,
    Let,
    Mut,
    Return,
    If,
    Else,
    Match,
    While,
    For,
    In,
    Break,
    Continue,
    Defer,
    Par,
    ParMap,
    Race,
    Timeout,
    Limit,
    Decide,
    Answer,
    Test,
    With,
    Mock,
    Extern,
    True,
    False,
    SelfLower,

    // Identifiers and literals
    Ident(String),
    IntLit(i128),
    FloatLit(f64),
    /// Exact decimal text (without trailing `d`), preserving scale and precision.
    DecimalLit(String),
    /// Duration literal normalized to nanoseconds.
    DurationLit(i64),
    StrLit(String),
    TaggedStr {
        tag: String,
        segments: Vec<TaggedStrSegment>,
    },
    CharLit(char),

    // Multi-char operators & punctuation
    Arrow,      // ->
    FatArrow,   // =>
    ColonColon, // ::
    DotDot,     // ..
    EqEq,       // ==
    BangEq,     // !=
    LtEq,       // <=
    GtEq,       // >=
    AndAnd,     // &&
    OrOr,       // ||

    // Single-char operators & punctuation
    Question, // ?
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
    Amp,      // &
    Pipe,     // |

    Eof,
}

impl TokenKind {
    pub fn keyword_from_str(s: &str) -> Option<TokenKind> {
        match s {
            "module" => Some(TokenKind::Module),
            "import" => Some(TokenKind::Import),
            "uses" => Some(TokenKind::Uses),
            "pub" => Some(TokenKind::Pub),
            "type" => Some(TokenKind::Type),
            "where" => Some(TokenKind::Where),
            "struct" => Some(TokenKind::Struct),
            "enum" => Some(TokenKind::Enum),
            "trait" => Some(TokenKind::Trait),
            "impl" => Some(TokenKind::Impl),
            "fn" => Some(TokenKind::Fn),
            "requires" => Some(TokenKind::Requires),
            "ensures" => Some(TokenKind::Ensures),
            "let" => Some(TokenKind::Let),
            "mut" => Some(TokenKind::Mut),
            "return" => Some(TokenKind::Return),
            "if" => Some(TokenKind::If),
            "else" => Some(TokenKind::Else),
            "match" => Some(TokenKind::Match),
            "while" => Some(TokenKind::While),
            "for" => Some(TokenKind::For),
            "in" => Some(TokenKind::In),
            "break" => Some(TokenKind::Break),
            "continue" => Some(TokenKind::Continue),
            "defer" => Some(TokenKind::Defer),
            "par" => Some(TokenKind::Par),
            "par_map" => Some(TokenKind::ParMap),
            "race" => Some(TokenKind::Race),
            "timeout" => Some(TokenKind::Timeout),
            "limit" => Some(TokenKind::Limit),
            "decide" => Some(TokenKind::Decide),
            "answer" => Some(TokenKind::Answer),
            "test" => Some(TokenKind::Test),
            "with" => Some(TokenKind::With),
            "mock" => Some(TokenKind::Mock),
            "extern" => Some(TokenKind::Extern),
            "true" => Some(TokenKind::True),
            "false" => Some(TokenKind::False),
            "self" => Some(TokenKind::SelfLower),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
}
