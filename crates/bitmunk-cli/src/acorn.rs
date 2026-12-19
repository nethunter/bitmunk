use std::collections::HashSet;
use std::fs;
use std::path::Path;

use bitmunk_sema::{
    build_lockfile, check_project, compute_dir_merkle_sha256, load_manifest, parse_acorn_bm,
    resolve_dep_dir, AcornLock, AcornManifest, ArchConfig, CheckOptions, DepSpec, Diagnostic,
    DEFAULT_MAX_CLONE_STMTS, DEFAULT_MAX_FILE_AST_NODES,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::paths::{infer_package_name, is_lib_project, resolve_project_dir};
use crate::pipeline::print_diagnostics;

fn escape_bm_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out
}

/// Format an `AcornManifest` as canonical Bitmunk `Package { ... }` syntax for `acorn.bm`.
pub fn format_acorn_bm(manifest: &AcornManifest) -> String {
    let mut out = String::new();
    out.push_str("Package {\n");
    out.push_str(&format!("    name: \"{}\",\n", escape_bm_str(&manifest.name)));
    out.push_str(&format!(
        "    version: \"{}\",\n",
        escape_bm_str(&manifest.version)
    ));
    let profile = manifest.ai_profile.as_deref().unwrap_or("none");
    out.push_str(&format!("    ai_profile: \"{}\",\n", escape_bm_str(profile)));

    out.push_str("    arch: Arch {\n");
    out.push_str(&format!(
        "        max_file_lines: {},\n",
        manifest.arch.max_file_lines
    ));
    if manifest.arch.max_file_ast_nodes != DEFAULT_MAX_FILE_AST_NODES {
        out.push_str(&format!(
            "        max_file_ast_nodes: {},\n",
            manifest.arch.max_file_ast_nodes
        ));
    }
    out.push_str(&format!(
        "        max_fn_lines: {}",
        manifest.arch.max_fn_lines
    ));
    if manifest.arch.max_clone_stmts != DEFAULT_MAX_CLONE_STMTS {
        out.push_str(&format!(
            ",\n        max_clone_stmts: {}\n",
            manifest.arch.max_clone_stmts
        ));
    } else {
        out.push('\n');
    }
    out.push_str("    },\n");

    if manifest.deps.is_empty() {
        out.push_str("    deps: []\n");
    } else {
        out.push_str("    deps: [\n");
        for (idx, dep) in manifest.deps.iter().enumerate() {
            out.push_str("        Dep {\n");
            out.push_str(&format!("            name: \"{}\"", escape_bm_str(&dep.name)));
            if let Some(ref p) = dep.path {
                out.push_str(&format!(",\n            path: \"{}\"", escape_bm_str(p)));
            }
            if let Some(ref g) = dep.git {
                out.push_str(&format!(",\n            git: \"{}\"", escape_bm_str(g)));
            }
            let mut caps = dep.allow_uses.clone();
            caps.sort();
            caps.dedup();
            let caps_lit = caps
                .iter()
                .map(|c| format!("\"{}\"", escape_bm_str(c)))
                .collect::<Vec<_>>()
                .join(", ");
            out.push_str(&format!(",\n            allow_uses: [{caps_lit}]\n"));
            if idx + 1 < manifest.deps.len() {
                out.push_str("        },\n");
            } else {
                out.push_str("        }\n");
            }
        }
        out.push_str("    ]\n");
    }

    out.push_str("}\n");
    out
}

pub fn write_lockfile(dir: &Path, lock: &AcornLock) -> Result<(), String> {
    let lock_path = dir.join("acorn.lock.json");
    let serialized = serde_json::to_string_pretty(lock)
        .map_err(|e| format!("failed to serialize acorn.lock.json: {e}"))?;
    fs::write(&lock_path, format!("{serialized}\n"))
        .map_err(|e| format!("failed to write `{}`: {e}", lock_path.display()))
}

pub fn load_lockfile(dir: &Path) -> Result<Option<AcornLock>, Diagnostic> {
    let lock_path = dir.join("acorn.lock.json");
    if !lock_path.is_file() {
        return Ok(None);
    }
    let label = lock_path.to_string_lossy().to_string();
    let content = fs::read_to_string(&lock_path).map_err(|e| {
        Diagnostic::error(
            "E_LOCKFILE_MISMATCH",
            format!("failed to read acorn.lock.json: {e}"),
            label.clone(),
            1,
            1,
        )
    })?;
    serde_json::from_str::<AcornLock>(&content)
        .map(Some)
        .map_err(|e| {
            Diagnostic::error(
                "E_LOCKFILE_MISMATCH",
                format!("invalid acorn.lock.json: {e}"),
                label,
                e.line() as u32,
                e.column() as u32,
            )
            .with_fix_hint("Run `acorn lock` to regenerate acorn.lock.json.")
        })
}

pub fn scaffold_project(dir: &Path, is_lib: bool, is_init: bool) -> Result<String, String> {
    if !is_init && dir.exists() {
        let mut entries = fs::read_dir(dir)
            .map_err(|e| format!("failed to inspect `{}`: {e}", dir.display()))?;
        if entries.next().is_some() {
            return Err(format!(
                "target directory `{}` already exists and is not empty; use `acorn init` instead",
                dir.display()
            ));
        }
    }

    let src_dir = dir.join("src");
    fs::create_dir_all(&src_dir)
        .map_err(|e| format!("failed to create `{}`: {e}", src_dir.display()))?;

    let pkg_name = infer_package_name(dir, None);
    let manifest = AcornManifest {
        name: pkg_name.clone(),
        version: "0.1.0".to_string(),
        ai_profile: Some("none".to_string()),
        arch: ArchConfig {
            max_file_lines: 500,
            max_fn_lines: 100,
            ..ArchConfig::default()
        },
        deps: Vec::new(),
    };

    let manifest_path = dir.join("acorn.bm");
    if !is_init || !manifest_path.exists() {
        let bm = format_acorn_bm(&manifest);
        parse_acorn_bm(&bm, "acorn.bm")
            .map_err(|d| format!("internal error generating acorn.bm: {}", d.message))?;
        fs::write(&manifest_path, bm)
            .map_err(|e| format!("failed to write `{}`: {e}", manifest_path.display()))?;
    }

    let lock_path = dir.join("acorn.lock.json");
    if !is_init || !lock_path.exists() {
        let lock = AcornLock::new();
        write_lockfile(dir, &lock)?;
    }

    if is_lib {
        let lib_path = src_dir.join("lib.bm");
        if !is_init || !lib_path.exists() {
            let content = r#"module lib

@intent("Add two integers using checked arithmetic")
pub fn add(a: Int, b: Int) -> Int {
    return a + b;
}

test "add computes sum" {
    assert_eq(add(20, 22), 42);
    assert_eq(add(-3, 5), 2);
}
"#;
            fs::write(&lib_path, content)
                .map_err(|e| format!("failed to write `{}`: {e}", lib_path.display()))?;
        }
    } else {
        let main_path = src_dir.join("main.bm");
        if !is_init || !main_path.exists() {
            let content = format!(
                r#"module main uses {{ io }}

@intent("Add two integers using checked arithmetic")
pub fn add(a: Int, b: Int) -> Int {{
    return a + b;
}}

@intent("Entry point for {pkg_name}")
pub fn main() -> Int {{
    let result = add(20, 22);
    println(result);
    return 0;
}}

test "add computes sum" {{
    assert_eq(add(20, 22), 42);
    assert_eq(add(0, 0), 0);
}}
"#
            );
            fs::write(&main_path, content)
                .map_err(|e| format!("failed to write `{}`: {e}", main_path.display()))?;
        }
    }

    Ok(pkg_name)
}

pub fn cmd_new_or_init(dir: &Path, is_lib: bool, is_init: bool, json: bool) -> i32 {
    match scaffold_project(dir, is_lib, is_init) {
        Ok(pkg_name) => {
            if json {
                let out = json!({
                    "ok": true,
                    "name": pkg_name,
                    "path": dir.to_string_lossy(),
                    "lib": is_lib,
                });
                println!("{}", serde_json::to_string_pretty(&out).unwrap_or_default());
            } else {
                let kind = if is_lib { "library" } else { "binary" };
                println!("created {kind} package `{pkg_name}` at {}", dir.display());
            }
            0
        }
        Err(msg) => {
            let d = Diagnostic::error(
                "E_SCAFFOLD_ERROR",
                msg,
                dir.to_string_lossy().to_string(),
                1,
                1,
            );
            print_diagnostics(&[d], json);
            1
        }
    }
}

pub fn cmd_add(
    dir: &Path,
    name: &str,
    dep_path: &str,
    allow_uses: Vec<String>,
    json: bool,
) -> i32 {
    let proj_dir = resolve_project_dir(dir);
    let mut manifest = match load_manifest(&proj_dir) {
        Ok(Some(m)) => m,
        Ok(None) => {
            let d = Diagnostic::error(
                "E_MANIFEST_ERROR",
                format!("no acorn.bm found in `{}`", proj_dir.display()),
                proj_dir.join("acorn.bm").to_string_lossy().to_string(),
                1,
                1,
            )
            .with_fix_hint("Run `acorn init` first.");
            print_diagnostics(&[d], json);
            return 1;
        }
        Err(diags) => {
            print_diagnostics(&diags, json);
            return 1;
        }
    };

    let mut caps: Vec<String> = allow_uses
        .into_iter()
        .flat_map(|s| {
            s.split(',')
                .map(|part| part.trim().to_string())
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
        })
        .collect();
    caps.sort();
    caps.dedup();

    let resolved_dep = resolve_dep_dir(&proj_dir, dep_path);
    if !resolved_dep.is_dir() {
        let d = Diagnostic::error(
            "E_DEP_NOT_FOUND",
            format!(
                "dependency `{name}` path `{}` does not exist or is not a directory",
                resolved_dep.display()
            ),
            proj_dir.join("acorn.bm").to_string_lossy().to_string(),
            1,
            1,
        );
        print_diagnostics(&[d], json);
        return 1;
    }

    let spec = DepSpec {
        name: name.to_string(),
        path: Some(dep_path.to_string()),
        git: None,
        allow_uses: caps.clone(),
    };
    if let Some(existing) = manifest.deps.iter_mut().find(|d| d.name == name) {
        *existing = spec;
    } else {
        manifest.deps.push(spec);
    }
    manifest.deps.sort_by(|a, b| a.name.cmp(&b.name));

    let bm_text = format_acorn_bm(&manifest);
    let bm_path = proj_dir.join("acorn.bm");
    if let Err(d) = parse_acorn_bm(&bm_text, &bm_path.to_string_lossy()) {
        print_diagnostics(&[d], json);
        return 1;
    }
    if let Err(e) = fs::write(&bm_path, bm_text) {
        let d = Diagnostic::error(
            "E_IO_ERROR",
            format!("failed to write acorn.bm: {e}"),
            bm_path.to_string_lossy().to_string(),
            1,
            1,
        );
        print_diagnostics(&[d], json);
        return 1;
    }

    let lock = match build_lockfile(&manifest, &proj_dir) {
        Ok(l) => l,
        Err(e) => {
            let d = Diagnostic::error(
                "E_LOCKFILE_ERROR",
                format!("failed to build acorn.lock.json: {e}"),
                proj_dir.join("acorn.lock.json").to_string_lossy().to_string(),
                1,
                1,
            );
            print_diagnostics(&[d], json);
            return 1;
        }
    };
    if let Err(msg) = write_lockfile(&proj_dir, &lock) {
        let d = Diagnostic::error(
            "E_LOCKFILE_ERROR",
            msg,
            proj_dir.join("acorn.lock.json").to_string_lossy().to_string(),
            1,
            1,
        );
        print_diagnostics(&[d], json);
        return 1;
    }

    let sha = lock
        .get(name)
        .map(|e| e.sha256_merkle.clone())
        .unwrap_or_default();

    if json {
        let out = json!({
            "ok": true,
            "name": name,
            "path": dep_path,
            "allow_uses": caps,
            "sha256_merkle": sha,
        });
        println!("{}", serde_json::to_string_pretty(&out).unwrap_or_default());
    } else {
        println!(
            "added dep `{name}` ({dep_path}) sha256={} allow_uses=[{}]",
            sha,
            caps.join(", ")
        );
    }
    0
}

pub fn cmd_lock(dir: &Path, json: bool) -> i32 {
    let proj_dir = resolve_project_dir(dir);
    let manifest = match load_manifest(&proj_dir) {
        Ok(Some(m)) => m,
        Ok(None) => {
            let d = Diagnostic::error(
                "E_MANIFEST_ERROR",
                format!("no acorn.bm found in `{}`", proj_dir.display()),
                proj_dir.join("acorn.bm").to_string_lossy().to_string(),
                1,
                1,
            );
            print_diagnostics(&[d], json);
            return 1;
        }
        Err(diags) => {
            print_diagnostics(&diags, json);
            return 1;
        }
    };

    let lock = match build_lockfile(&manifest, &proj_dir) {
        Ok(l) => l,
        Err(e) => {
            let d = Diagnostic::error(
                "E_LOCKFILE_ERROR",
                format!("failed to compute lockfile hashes: {e}"),
                proj_dir.join("acorn.lock.json").to_string_lossy().to_string(),
                1,
                1,
            );
            print_diagnostics(&[d], json);
            return 1;
        }
    };

    if let Err(msg) = write_lockfile(&proj_dir, &lock) {
        let d = Diagnostic::error(
            "E_LOCKFILE_ERROR",
            msg,
            proj_dir.join("acorn.lock.json").to_string_lossy().to_string(),
            1,
            1,
        );
        print_diagnostics(&[d], json);
        return 1;
    }

    if json {
        println!("{}", serde_json::to_string_pretty(&lock).unwrap_or_default());
    } else {
        println!(
            "locked {} dependency(ies) in {}",
            lock.len(),
            proj_dir.join("acorn.lock.json").display()
        );
    }
    0
}

pub fn verify_project(dir: &Path) -> Vec<Diagnostic> {
    let proj_dir = resolve_project_dir(dir);
    let manifest = match load_manifest(&proj_dir) {
        Ok(Some(m)) => m,
        Ok(None) => {
            return vec![Diagnostic::error(
                "E_MANIFEST_ERROR",
                format!("no acorn.bm found in `{}`", proj_dir.display()),
                proj_dir.join("acorn.bm").to_string_lossy().to_string(),
                1,
                1,
            )];
        }
        Err(diags) => return diags,
    };

    let mut diags = Vec::new();
    if manifest.deps.is_empty() {
        return diags;
    }

    let lock_path = proj_dir.join("acorn.lock.json");
    let lock_label = lock_path.to_string_lossy().to_string();
    let lock = match load_lockfile(&proj_dir) {
        Ok(Some(l)) => l,
        Ok(None) => {
            diags.push(
                Diagnostic::error(
                    "E_LOCKFILE_MISMATCH",
                    format!(
                        "missing acorn.lock.json for package `{}` with {} dependency(ies)",
                        manifest.name,
                        manifest.deps.len()
                    ),
                    lock_label,
                    1,
                    1,
                )
                .with_invariant("All dependencies must be pinned with verified SHA-256 Merkle hashes in acorn.lock.json.")
                .with_fix_hint("Run `acorn lock` to generate acorn.lock.json."),
            );
            return diags;
        }
        Err(d) => {
            diags.push(d);
            return diags;
        }
    };

    for dep in &manifest.deps {
        let Some(entry) = lock.get(&dep.name) else {
            diags.push(
                Diagnostic::error(
                    "E_LOCKFILE_MISMATCH",
                    format!(
                        "dependency `{}` declared in acorn.bm is missing from acorn.lock.json",
                        dep.name
                    ),
                    &lock_label,
                    1,
                    1,
                )
                .with_fix_hint("Run `acorn lock` to pin all declared dependencies."),
            );
            continue;
        };

        let mut expected_caps = dep.allow_uses.clone();
        expected_caps.sort();
        expected_caps.dedup();
        let mut locked_caps = entry.allowed_uses.clone();
        locked_caps.sort();
        locked_caps.dedup();
        if expected_caps != locked_caps {
            diags.push(
                Diagnostic::error(
                    "E_LOCKFILE_MISMATCH",
                    format!(
                        "dependency `{}` allow_uses mismatch: acorn.bm has {:?}, acorn.lock.json has {:?}",
                        dep.name, expected_caps, locked_caps
                    ),
                    &lock_label,
                    1,
                    1,
                )
                .with_fix_hint("Run `acorn lock` after intentionally changing dependency capabilities."),
            );
        }

        if let Some(ref rel) = dep.path {
            let resolved = resolve_dep_dir(&proj_dir, rel);
            if !resolved.is_dir() {
                diags.push(Diagnostic::error(
                    "E_LOCKFILE_MISMATCH",
                    format!(
                        "dependency `{}` directory `{}` is missing",
                        dep.name,
                        resolved.display()
                    ),
                    &lock_label,
                    1,
                    1,
                ));
                continue;
            }
            match compute_dir_merkle_sha256(&resolved) {
                Ok(actual_sha) => {
                    if actual_sha != entry.sha256_merkle {
                        diags.push(
                            Diagnostic::error(
                                "E_LOCKFILE_MISMATCH",
                                format!(
                                    "dependency `{}` Merkle hash mismatch: expected {}, actual {}",
                                    dep.name, entry.sha256_merkle, actual_sha
                                ),
                                &lock_label,
                                1,
                                1,
                            )
                            .with_invariant("Dependency contents must match their pinned SHA-256 Merkle hash.")
                            .with_fix_hint("Restore tampered dependency files or run `acorn lock` if the change is intentional."),
                        );
                    }
                }
                Err(e) => {
                    diags.push(Diagnostic::error(
                        "E_LOCKFILE_MISMATCH",
                        format!("failed to hash dependency `{}`: {e}", dep.name),
                        &lock_label,
                        1,
                        1,
                    ));
                }
            }
        }
    }

    // Capability audit via semantic check on the project and any path dependencies.
    let mut seen_diags = HashSet::new();
    let root_opts = CheckOptions {
        allow_untested: true,
        check_dead_code: false,
        check_clones: false,
        is_lib: is_lib_project(&proj_dir),
        ..CheckOptions::default()
    };
    let checked = check_project(&proj_dir, &root_opts);
    for d in checked.diagnostics {
        if d.code == "E_DEP_CAPABILITY_VIOLATION" {
            let key = (d.code.clone(), d.file.clone(), d.line, d.message.clone());
            if seen_diags.insert(key) {
                diags.push(d);
            }
        }
    }

    // Also audit each dependency's own declared capabilities even if not imported by root yet.
    for dep in &manifest.deps {
        if let Some(ref rel) = dep.path {
            let dep_dir = resolve_dep_dir(&proj_dir, rel);
            if !dep_dir.is_dir() {
                continue;
            }
            let dep_opts = CheckOptions {
                allow_untested: true,
                check_dead_code: false,
                check_clones: false,
                is_lib: is_lib_project(&dep_dir),
                ..CheckOptions::default()
            };
            let dep_checked = check_project(&dep_dir, &dep_opts);
            for m in &dep_checked.modules {
                for cap in &m.uses_caps {
                    if !dep.allow_uses.iter().any(|allowed| allowed == cap) {
                        let msg = format!(
                            "dependency `{}` module `{}` declares capability `{cap}` which is not allowed by acorn.bm `allow_uses`",
                            dep.name, m.name
                        );
                        let key = (
                            "E_DEP_CAPABILITY_VIOLATION".to_string(),
                            m.file.clone(),
                            1u32,
                            msg.clone(),
                        );
                        if seen_diags.insert(key) {
                            diags.push(
                                Diagnostic::error(
                                    "E_DEP_CAPABILITY_VIOLATION",
                                    msg,
                                    &m.file,
                                    1,
                                    1,
                                )
                                .with_invariant("External dependencies may only use capabilities explicitly granted in acorn.bm.")
                                .with_fix_hint(format!(
                                    "Remove `{cap}` from the dependency or add \"{cap}\" to `Dep {{ name: \"{}\", allow_uses: [...] }}`.",
                                    dep.name
                                )),
                            );
                        }
                    }
                }
            }
        }
    }

    diags
}

pub fn cmd_verify(dir: &Path, json: bool) -> i32 {
    let diags = verify_project(dir);
    let has_err = diags.iter().any(|d| d.is_error());
    if has_err {
        print_diagnostics(&diags, json);
        return 1;
    }

    if json {
        let out = json!({
            "ok": true,
            "path": resolve_project_dir(dir).to_string_lossy(),
            "diagnostics": [],
        });
        println!("{}", serde_json::to_string_pretty(&out).unwrap_or_default());
    } else {
        println!("verified: lockfile Merkle hashes and dependency capabilities ok");
    }
    0
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct TreeDepNode {
    name: String,
    version: Option<String>,
    path: Option<String>,
    git: Option<String>,
    sha256_merkle: Option<String>,
    allow_uses: Vec<String>,
    deps: Vec<TreeDepNode>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct TreeReport {
    name: String,
    version: String,
    deps: Vec<TreeDepNode>,
}

fn build_dep_nodes(
    pkg_dir: &Path,
    manifest: &AcornManifest,
    lock: Option<&AcornLock>,
    visited: &mut HashSet<String>,
) -> Vec<TreeDepNode> {
    let mut nodes = Vec::new();
    for dep in &manifest.deps {
        let sha = lock
            .and_then(|l| l.get(&dep.name))
            .map(|e| e.sha256_merkle.clone())
            .or_else(|| {
                dep.path.as_ref().and_then(|rel| {
                    let resolved = resolve_dep_dir(pkg_dir, rel);
                    compute_dir_merkle_sha256(&resolved).ok()
                })
            });

        let mut version = None;
        let mut children = Vec::new();
        if let Some(ref rel) = dep.path {
            let resolved = resolve_dep_dir(pkg_dir, rel);
            if resolved.is_dir() && visited.insert(dep.name.clone()) {
                if let Ok(Some(sub_manifest)) = load_manifest(&resolved) {
                    version = Some(sub_manifest.version.clone());
                    let sub_lock = load_lockfile(&resolved).ok().flatten();
                    children = build_dep_nodes(&resolved, &sub_manifest, sub_lock.as_ref(), visited);
                }
                visited.remove(&dep.name);
            }
        }

        let mut allow_uses = dep.allow_uses.clone();
        allow_uses.sort();
        allow_uses.dedup();
        nodes.push(TreeDepNode {
            name: dep.name.clone(),
            version,
            path: dep.path.clone(),
            git: dep.git.clone(),
            sha256_merkle: sha,
            allow_uses,
            deps: children,
        });
    }
    nodes
}

fn print_tree_nodes(nodes: &[TreeDepNode], prefix: &str) {
    for (idx, node) in nodes.iter().enumerate() {
        let is_last = idx + 1 == nodes.len();
        let branch = if is_last { "└── " } else { "├── " };
        let short_sha = node
            .sha256_merkle
            .as_deref()
            .map(|s| if s.len() > 12 { &s[..12] } else { s })
            .unwrap_or("unlocked");
        let ver = node
            .version
            .as_deref()
            .map(|v| format!(" v{v}"))
            .unwrap_or_default();
        let caps = if node.allow_uses.is_empty() {
            "none".to_string()
        } else {
            node.allow_uses.join(",")
        };
        println!(
            "{prefix}{branch}{}{ver} (sha256:{short_sha}, allow_uses:[{caps}])",
            node.name
        );
        let child_prefix = if is_last {
            format!("{prefix}    ")
        } else {
            format!("{prefix}│   ")
        };
        print_tree_nodes(&node.deps, &child_prefix);
    }
}

pub fn cmd_tree(dir: &Path, json: bool) -> i32 {
    let proj_dir = resolve_project_dir(dir);
    let manifest = match load_manifest(&proj_dir) {
        Ok(Some(m)) => m,
        Ok(None) => {
            let d = Diagnostic::error(
                "E_MANIFEST_ERROR",
                format!("no acorn.bm found in `{}`", proj_dir.display()),
                proj_dir.join("acorn.bm").to_string_lossy().to_string(),
                1,
                1,
            );
            print_diagnostics(&[d], json);
            return 1;
        }
        Err(diags) => {
            print_diagnostics(&diags, json);
            return 1;
        }
    };

    let lock = load_lockfile(&proj_dir).ok().flatten();
    let mut visited = HashSet::new();
    visited.insert(manifest.name.clone());
    let deps = build_dep_nodes(&proj_dir, &manifest, lock.as_ref(), &mut visited);

    let report = TreeReport {
        name: manifest.name,
        version: manifest.version,
        deps,
    };

    if json {
        println!("{}", serde_json::to_string_pretty(&report).unwrap_or_default());
    } else {
        println!("{} v{}", report.name, report.version);
        print_tree_nodes(&report.deps, "");
    }
    0
}

/// Verify lockfile and capability limits automatically before build/test/run/check if deps exist.
pub fn maybe_verify_deps(path: &Path, json: bool) -> bool {
    let proj_dir = resolve_project_dir(path);
    if let Ok(Some(manifest)) = load_manifest(&proj_dir) {
        if !manifest.deps.is_empty() {
            let diags = verify_project(&proj_dir);
            if diags.iter().any(|d| d.is_error()) {
                print_diagnostics(&diags, json);
                return false;
            }
        }
    }
    true
}
