use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use bitmunk_ast::{parse_expr_str, Expr, LexError, Literal, ParseError};
use serde::{Deserialize, Serialize};

use crate::diagnostics::Diagnostic;

pub const DEFAULT_MAX_FILE_LINES: usize = 500;
pub const DEFAULT_MAX_FILE_AST_NODES: usize = 3500;
pub const DEFAULT_MAX_FN_LINES: usize = 100;
pub const DEFAULT_MAX_CLONE_STMTS: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchConfig {
    #[serde(default = "default_max_file_lines")]
    pub max_file_lines: usize,
    #[serde(default = "default_max_file_ast_nodes")]
    pub max_file_ast_nodes: usize,
    #[serde(default = "default_max_fn_lines")]
    pub max_fn_lines: usize,
    #[serde(default = "default_max_clone_stmts")]
    pub max_clone_stmts: usize,
}

fn default_max_file_lines() -> usize {
    DEFAULT_MAX_FILE_LINES
}
fn default_max_file_ast_nodes() -> usize {
    DEFAULT_MAX_FILE_AST_NODES
}
fn default_max_fn_lines() -> usize {
    DEFAULT_MAX_FN_LINES
}
fn default_max_clone_stmts() -> usize {
    DEFAULT_MAX_CLONE_STMTS
}

impl Default for ArchConfig {
    fn default() -> Self {
        Self {
            max_file_lines: DEFAULT_MAX_FILE_LINES,
            max_file_ast_nodes: DEFAULT_MAX_FILE_AST_NODES,
            max_fn_lines: DEFAULT_MAX_FN_LINES,
            max_clone_stmts: DEFAULT_MAX_CLONE_STMTS,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DepSpec {
    pub name: String,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub git: Option<String>,
    #[serde(default)]
    pub allow_uses: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcornManifest {
    pub name: String,
    #[serde(default = "default_version")]
    pub version: String,
    #[serde(default)]
    pub ai_profile: Option<String>,
    #[serde(default)]
    pub arch: ArchConfig,
    #[serde(default)]
    pub deps: Vec<DepSpec>,
}

fn default_version() -> String {
    "0.1.0".to_string()
}

impl Default for AcornManifest {
    fn default() -> Self {
        Self {
            name: "app".to_string(),
            version: default_version(),
            ai_profile: None,
            arch: ArchConfig::default(),
            deps: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LockEntry {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    pub sha256_merkle: String,
    pub allowed_uses: Vec<String>,
}

pub type AcornLock = BTreeMap<String, LockEntry>;

pub fn load_manifest(dir: &Path) -> Result<Option<AcornManifest>, Vec<Diagnostic>> {
    let bm_path = dir.join("acorn.bm");
    if bm_path.is_file() {
        let label = bm_path.to_string_lossy().to_string();
        let src = fs::read_to_string(&bm_path).map_err(|e| {
            vec![Diagnostic::error(
                "E_MANIFEST_ERROR",
                format!("failed to read acorn.bm: {e}"),
                label.clone(),
                1,
                1,
            )]
        })?;
        return parse_acorn_bm(&src, &label).map(Some).map_err(|d| vec![d]);
    }

    let json_path = dir.join("acorn.json");
    if json_path.is_file() {
        let label = json_path.to_string_lossy().to_string();
        let src = fs::read_to_string(&json_path).map_err(|e| {
            vec![Diagnostic::error(
                "E_MANIFEST_ERROR",
                format!("failed to read acorn.json: {e}"),
                label.clone(),
                1,
                1,
            )]
        })?;
        return parse_acorn_json(&src, &label)
            .map(Some)
            .map_err(|d| vec![d]);
    }

    Ok(None)
}

pub fn parse_acorn_json(src: &str, file_label: &str) -> Result<AcornManifest, Diagnostic> {
    serde_json::from_str::<AcornManifest>(src).map_err(|e| {
        Diagnostic::error(
            "E_MANIFEST_ERROR",
            format!("invalid acorn.json manifest: {e}"),
            file_label,
            e.line() as u32,
            e.column() as u32,
        )
        .with_fix_hint("Ensure acorn.json matches { name, version, ai_profile, arch, deps }.")
    })
}

pub fn parse_acorn_bm(src: &str, file_label: &str) -> Result<AcornManifest, Diagnostic> {
    let expr = parse_expr_str(src, 0).map_err(|err| match err {
        ParseError::Lex(LexError::ProseCommentBanned { span, message }) => Diagnostic::error(
            "E_PROSE_COMMENT_BANNED",
            message,
            file_label,
            span.line,
            span.col,
        )
        .with_invariant("No prose comments are permitted in Bitmunk or acorn.bm files.")
        .with_fix_hint("Remove // or /* */ comments from acorn.bm."),
        other => {
            let (line, col) = match &other {
                ParseError::UnexpectedToken { span, .. }
                | ParseError::InvalidSyntax { span, .. } => (span.line, span.col),
                ParseError::Lex(l) => match l {
                    LexError::ProseCommentBanned { span, .. }
                    | LexError::UnterminatedString { span }
                    | LexError::UnterminatedChar { span }
                    | LexError::InvalidEscape { span, .. }
                    | LexError::InvalidNumber { span, .. }
                    | LexError::InvalidDuration { span, .. }
                    | LexError::UnterminatedInterpolation { span }
                    | LexError::UnexpectedChar { span, .. } => (span.line, span.col),
                },
            };
            Diagnostic::error(
                "E_MANIFEST_ERROR",
                format!("failed to parse acorn.bm: {other}"),
                file_label,
                line,
                col,
            )
            .with_fix_hint("acorn.bm must be a single `Package { name: ..., version: ..., ... }` expression.")
        }
    })?;

    let (path, fields, span) = match expr {
        Expr::StructLit {
            path, fields, span, ..
        } => (path, fields, span),
        other => {
            let sp = other.span();
            return Err(Diagnostic::error(
                "E_MANIFEST_ERROR",
                "acorn.bm root expression must be `Package { ... }`",
                file_label,
                sp.line,
                sp.col,
            ));
        }
    };

    if path.last().map(|s| s.as_str()) != Some("Package") {
        return Err(Diagnostic::error(
            "E_MANIFEST_ERROR",
            format!(
                "acorn.bm root struct must be `Package`, found `{}`",
                path.join("::")
            ),
            file_label,
            span.line,
            span.col,
        ));
    }

    let mut manifest = AcornManifest::default();
    let mut saw_name = false;

    for field in fields {
        match field.name.as_str() {
            "name" => {
                manifest.name = expect_str(&field.value, "Package.name", file_label)?;
                saw_name = true;
            }
            "version" => {
                manifest.version = expect_str(&field.value, "Package.version", file_label)?;
            }
            "ai_profile" => {
                let s = expect_str(&field.value, "Package.ai_profile", file_label)?;
                manifest.ai_profile = Some(s);
            }
            "arch" => {
                manifest.arch = parse_arch_expr(&field.value, file_label)?;
            }
            "deps" => {
                manifest.deps = parse_deps_expr(&field.value, file_label)?;
            }
            other => {
                return Err(Diagnostic::error(
                    "E_MANIFEST_ERROR",
                    format!("unknown field `{other}` in Package manifest"),
                    file_label,
                    field.span.line,
                    field.span.col,
                )
                .with_fix_hint("Allowed fields: name, version, ai_profile, arch, deps."));
            }
        }
    }

    if !saw_name {
        return Err(Diagnostic::error(
            "E_MANIFEST_ERROR",
            "Package manifest is missing required field `name`",
            file_label,
            span.line,
            span.col,
        ));
    }

    Ok(manifest)
}

fn parse_arch_expr(expr: &Expr, file_label: &str) -> Result<ArchConfig, Diagnostic> {
    let (path, fields, span) = match expr {
        Expr::StructLit {
            path, fields, span, ..
        } => (path, fields, span),
        other => {
            let sp = other.span();
            return Err(Diagnostic::error(
                "E_MANIFEST_ERROR",
                "Package.arch must be an `Arch { ... }` struct literal",
                file_label,
                sp.line,
                sp.col,
            ));
        }
    };
    if path.last().map(|s| s.as_str()) != Some("Arch") {
        return Err(Diagnostic::error(
            "E_MANIFEST_ERROR",
            format!("expected `Arch`, found `{}`", path.join("::")),
            file_label,
            span.line,
            span.col,
        ));
    }

    let mut arch = ArchConfig::default();
    for field in fields {
        let val = expect_usize(&field.value, &format!("Arch.{}", field.name), file_label)?;
        match field.name.as_str() {
            "max_file_lines" => arch.max_file_lines = val,
            "max_file_ast_nodes" => arch.max_file_ast_nodes = val,
            "max_fn_lines" => arch.max_fn_lines = val,
            "max_clone_stmts" => arch.max_clone_stmts = val,
            other => {
                return Err(Diagnostic::error(
                    "E_MANIFEST_ERROR",
                    format!("unknown field `{other}` in Arch config"),
                    file_label,
                    field.span.line,
                    field.span.col,
                ));
            }
        }
    }
    Ok(arch)
}

fn parse_deps_expr(expr: &Expr, file_label: &str) -> Result<Vec<DepSpec>, Diagnostic> {
    let elems = match expr {
        Expr::List { elems, .. } => elems,
        other => {
            let sp = other.span();
            return Err(Diagnostic::error(
                "E_MANIFEST_ERROR",
                "Package.deps must be a list of `Dep { ... }` entries",
                file_label,
                sp.line,
                sp.col,
            ));
        }
    };

    let mut deps = Vec::with_capacity(elems.len());
    for elem in elems {
        let (path, fields, span) = match elem {
            Expr::StructLit {
                path, fields, span, ..
            } => (path, fields, span),
            other => {
                let sp = other.span();
                return Err(Diagnostic::error(
                    "E_MANIFEST_ERROR",
                    "each entry in Package.deps must be a `Dep { ... }` struct literal",
                    file_label,
                    sp.line,
                    sp.col,
                ));
            }
        };
        if path.last().map(|s| s.as_str()) != Some("Dep") {
            return Err(Diagnostic::error(
                "E_MANIFEST_ERROR",
                format!("expected `Dep`, found `{}`", path.join("::")),
                file_label,
                span.line,
                span.col,
            ));
        }

        let mut name = None;
        let mut dep_path = None;
        let mut git = None;
        let mut allow_uses = Vec::new();

        for field in fields {
            match field.name.as_str() {
                "name" => name = Some(expect_str(&field.value, "Dep.name", file_label)?),
                "path" => dep_path = Some(expect_str(&field.value, "Dep.path", file_label)?),
                "git" => git = Some(expect_str(&field.value, "Dep.git", file_label)?),
                "allow_uses" => {
                    let list = match &field.value {
                        Expr::List { elems, .. } => elems,
                        other => {
                            let sp = other.span();
                            return Err(Diagnostic::error(
                                "E_MANIFEST_ERROR",
                                "Dep.allow_uses must be a list of capability strings",
                                file_label,
                                sp.line,
                                sp.col,
                            ));
                        }
                    };
                    for item in list {
                        allow_uses.push(expect_str(item, "Dep.allow_uses[]", file_label)?);
                    }
                }
                other => {
                    return Err(Diagnostic::error(
                        "E_MANIFEST_ERROR",
                        format!("unknown field `{other}` in Dep entry"),
                        file_label,
                        field.span.line,
                        field.span.col,
                    ));
                }
            }
        }

        let name = name.ok_or_else(|| {
            Diagnostic::error(
                "E_MANIFEST_ERROR",
                "Dep entry is missing required field `name`",
                file_label,
                span.line,
                span.col,
            )
        })?;

        deps.push(DepSpec {
            name,
            path: dep_path,
            git,
            allow_uses,
        });
    }

    Ok(deps)
}

fn expect_str(expr: &Expr, ctx: &str, file_label: &str) -> Result<String, Diagnostic> {
    match expr {
        Expr::Lit {
            lit: Literal::Str(s),
            ..
        } => Ok(s.clone()),
        other => {
            let sp = other.span();
            Err(Diagnostic::error(
                "E_MANIFEST_ERROR",
                format!("{ctx} must be a string literal"),
                file_label,
                sp.line,
                sp.col,
            ))
        }
    }
}

fn expect_usize(expr: &Expr, ctx: &str, file_label: &str) -> Result<usize, Diagnostic> {
    match expr {
        Expr::Lit {
            lit: Literal::Int(v),
            span,
        } if *v >= 0 => usize::try_from(*v).map_err(|_| {
            Diagnostic::error(
                "E_MANIFEST_ERROR",
                format!("{ctx} integer value out of range"),
                file_label,
                span.line,
                span.col,
            )
        }),
        other => {
            let sp = other.span();
            Err(Diagnostic::error(
                "E_MANIFEST_ERROR",
                format!("{ctx} must be a non-negative integer literal"),
                file_label,
                sp.line,
                sp.col,
            ))
        }
    }
}

pub fn build_lockfile(manifest: &AcornManifest, pkg_root: &Path) -> std::io::Result<AcornLock> {
    let mut lock = AcornLock::new();
    for dep in &manifest.deps {
        let mut allowed_uses = dep.allow_uses.clone();
        allowed_uses.sort();
        allowed_uses.dedup();
        let sha = if let Some(ref rel) = dep.path {
            let resolved = resolve_dep_dir(pkg_root, rel);
            if resolved.is_dir() {
                compute_dir_merkle_sha256(&resolved)?
            } else {
                sha256_hex(b"missing")
            }
        } else {
            sha256_hex(dep.git.as_deref().unwrap_or("").as_bytes())
        };
        lock.insert(
            dep.name.clone(),
            LockEntry {
                path: dep.path.clone(),
                sha256_merkle: sha,
                allowed_uses,
            },
        );
    }
    Ok(lock)
}

pub fn resolve_dep_dir(pkg_root: &Path, dep_path: &str) -> PathBuf {
    let p = Path::new(dep_path);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        pkg_root.join(p)
    }
}

pub fn compute_dir_merkle_sha256(dir: &Path) -> std::io::Result<String> {
    let mut files = Vec::new();
    collect_files(dir, dir, &mut files)?;
    files.sort_by(|a, b| a.0.cmp(&b.0));

    let mut combined = Vec::new();
    for (rel, full) in files {
        let bytes = fs::read(&full)?;
        let digest = sha256_hex(&bytes);
        combined.extend_from_slice(rel.as_bytes());
        combined.push(b':');
        combined.extend_from_slice(digest.as_bytes());
        combined.push(b'\n');
    }
    Ok(sha256_hex(&combined))
}

fn collect_files(
    root: &Path,
    cur: &Path,
    out: &mut Vec<(String, PathBuf)>,
) -> std::io::Result<()> {
    let mut entries: Vec<_> = fs::read_dir(cur)?.collect::<Result<Vec<_>, _>>()?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str == ".git" || name_str == "target" || name_str == ".bitmunk" {
            continue;
        }
        let path = entry.path();
        if path.is_dir() {
            collect_files(root, &path, out)?;
        } else if path.is_file() {
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            out.push((rel, path));
        }
    }
    Ok(())
}

/// Pure-Rust FIPS 180-4 SHA-256 returning lowercase hex digest.
pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];

    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = data.to_vec();
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    let mut w = [0u32; 64];
    for chunk in msg.chunks_exact(64) {
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let mut a = h[0];
        let mut b = h[1];
        let mut c = h[2];
        let mut d = h[3];
        let mut e = h[4];
        let mut f = h[5];
        let mut g = h[6];
        let mut hh = h[7];

        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut out = String::with_capacity(64);
    for word in h {
        use std::fmt::Write;
        let _ = write!(&mut out, "{word:08x}");
    }
    out
}
