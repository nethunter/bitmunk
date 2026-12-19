use std::fmt::Write as _;

/// Escape a UTF-8 string as a C11 string literal (including surrounding quotes).
/// Uses octal escapes for non-printable/non-ASCII bytes so byte counts match UTF-8 length exactly.
pub fn c_string_literal(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for b in s.bytes() {
        match b {
            b'"' => out.push_str("\\\""),
            b'\\' => out.push_str("\\\\"),
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            b'\t' => out.push_str("\\t"),
            0x20..=0x7e => out.push(b as char),
            _ => {
                // Use fixed 3-digit octal escape to avoid ambiguity with following hex digits.
                let _ = write!(out, "\\{b:03o}");
            }
        }
    }
    out.push('"');
    out
}

/// Emit a C11 constant-expression initializer for `BmStr`:
/// `{(const uint8_t*)"...", N, NULL}`
/// Safe for global/static initializers under strict `-std=c11`.
pub fn c_bm_str_const(s: &str) -> String {
    let lit = c_string_literal(s);
    let byte_len = s.len();
    format!("{{(const uint8_t*){lit}, {byte_len}ULL, NULL}}")
}

/// Emit a C11 compound literal for `BmStr` usable in expression positions.
pub fn c_bm_str_expr(s: &str) -> String {
    let lit = c_string_literal(s);
    let byte_len = s.len();
    format!("((BmStr){{(const uint8_t*){lit}, {byte_len}ULL, NULL}})")
}

/// Escape a file path for a C `#line <line> "<file>"` directive.
pub fn c_line_directive(line: u32, file: &str) -> String {
    let safe_line = if line == 0 { 1 } else { line };
    let lit = c_string_literal(file);
    format!("#line {safe_line} {lit}")
}

/// Mangle an arbitrary name into a safe C11 identifier component.
pub fn mangle_ident(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            out.push(ch);
        } else if ch == '.' || ch == ':' || ch == '-' || ch == '/' {
            out.push('_');
        } else {
            let _ = write!(out, "_x{:x}_", ch as u32);
        }
    }
    if out.is_empty() {
        return "_empty".to_string();
    }
    if out.as_bytes()[0].is_ascii_digit() {
        out.insert(0, '_');
    }
    if is_c_keyword(&out) {
        out.push('_');
    }
    out
}

/// Mangle a qualified module/item path into a deterministic C identifier suffix.
pub fn mangle_path(module: &str, name: &str) -> String {
    if module.is_empty() {
        mangle_ident(name)
    } else {
        format!("{}__{}", mangle_ident(module), mangle_ident(name))
    }
}

/// Mangle a type name (including generics like `Option<Int>` or `Score<0, 10>`)
/// into a deterministic C identifier.
pub fn mangle_type_key(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 8);
    let mut chars = name.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            'a'..='z' | 'A'..='Z' | '0'..='9' | '_' => out.push(ch),
            '<' => out.push_str("_LT_"),
            '>' => out.push_str("_GT_"),
            ',' => out.push_str("_CM_"),
            '[' => out.push_str("_LB_"),
            ']' => out.push_str("_RB_"),
            '(' => out.push_str("_LP_"),
            ')' => out.push_str("_RP_"),
            ':' => {
                if chars.peek() == Some(&':') {
                    chars.next();
                    out.push_str("__");
                } else {
                    out.push('_');
                }
            }
            '.' => out.push('_'),
            '-' => out.push_str("_NEG_"),
            ' ' | '\t' => {}
            _ => {
                let _ = write!(out, "_x{:x}_", ch as u32);
            }
        }
    }
    if out.is_empty() {
        "Unit".to_string()
    } else {
        out
    }
}

pub fn is_c_keyword(s: &str) -> bool {
    matches!(
        s,
        "auto"
            | "break"
            | "case"
            | "char"
            | "const"
            | "continue"
            | "default"
            | "do"
            | "double"
            | "else"
            | "enum"
            | "extern"
            | "float"
            | "for"
            | "goto"
            | "if"
            | "inline"
            | "int"
            | "long"
            | "register"
            | "restrict"
            | "return"
            | "short"
            | "signed"
            | "sizeof"
            | "static"
            | "struct"
            | "switch"
            | "typedef"
            | "union"
            | "unsigned"
            | "void"
            | "volatile"
            | "while"
            | "_Alignas"
            | "_Alignof"
            | "_Atomic"
            | "_Bool"
            | "_Complex"
            | "_Generic"
            | "_Imaginary"
            | "_Noreturn"
            | "_Static_assert"
            | "_Thread_local"
            | "bool"
            | "true"
            | "false"
            | "main"
            | "errno"
            | "stdin"
            | "stdout"
            | "stderr"
            | "NULL"
    )
}

/// Simple deterministic C source builder with indentation tracking.
#[derive(Default)]
pub struct CodeWriter {
    buf: String,
    indent: usize,
    last_line_directive: Option<(u32, String)>,
}

impl CodeWriter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn into_string(self) -> String {
        self.buf
    }

    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    pub fn push_indent(&mut self) {
        self.indent += 1;
    }

    pub fn pop_indent(&mut self) {
        self.indent = self.indent.saturating_sub(1);
    }

    pub fn write_raw(&mut self, s: &str) {
        self.buf.push_str(s);
    }

    pub fn line(&mut self, s: &str) {
        if !s.is_empty() {
            for _ in 0..self.indent {
                self.buf.push_str("    ");
            }
            self.buf.push_str(s);
        }
        self.buf.push('\n');
    }

    pub fn line_raw(&mut self, s: &str) {
        self.buf.push_str(s);
        self.buf.push('\n');
    }

    pub fn blank(&mut self) {
        self.buf.push('\n');
    }

    /// Emit `#line <line> "<file>"` if it differs from the previous directive.
    pub fn emit_line_directive(&mut self, line: u32, file: &str) {
        if file.is_empty() || line == 0 {
            return;
        }
        if let Some((prev_l, ref prev_f)) = self.last_line_directive {
            if prev_l == line && prev_f == file {
                return;
            }
        }
        self.buf.push_str(&c_line_directive(line, file));
        self.buf.push('\n');
        self.last_line_directive = Some((line, file.to_string()));
    }

    /// Reset line directive tracking (e.g. before emitting runtime glue sections).
    pub fn reset_line_directive(&mut self) {
        self.last_line_directive = None;
    }

    pub fn append(&mut self, other: &CodeWriter) {
        self.buf.push_str(&other.buf);
    }
}
