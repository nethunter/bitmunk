use std::env;
use std::path::{Path, PathBuf};

use bitmunk_sema::AcornManifest;

#[derive(Debug, Clone)]
pub struct ToolchainPaths {
    pub home: PathBuf,
    pub include_dir: PathBuf,
    pub rt_lib: PathBuf,
    pub ai_lib: Option<PathBuf>,
}

fn has_runtime_header(dir: &Path) -> bool {
    dir.join("include").join("bitmunk_rt.h").is_file()
}

fn current_exe_candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(exe) = env::current_exe() {
        if let Ok(canon) = std::fs::canonicalize(&exe) {
            if canon != exe {
                out.push(canon);
            }
        }
        out.push(exe);
    }
    out
}

fn resolve_bitmunk_home(
    env_home: Option<PathBuf>,
    exe_candidates: &[PathBuf],
    cwd: Option<PathBuf>,
) -> PathBuf {
    if let Some(p) = env_home {
        if has_runtime_header(&p) {
            return p;
        }
    }

    for exe in exe_candidates {
        if let Some(exe_dir) = exe.parent() {
            // Walk ancestors to cover:
            // - Flat bundle:       <home>/{bitmunk,acorn}
            // - Release archive:   <home>/bin/{bitmunk,acorn}
            // - Cargo build:       <home>/stage0/target/{release,debug}/{bitmunk-stage0,acorn}
            // - Cargo cross/tests: <home>/stage0/target/<triple>/{release,debug}/...
            for ancestor in exe_dir.ancestors() {
                if has_runtime_header(ancestor) {
                    return ancestor.to_path_buf();
                }
            }
        }
    }

    if let Some(cwd) = cwd {
        for ancestor in cwd.ancestors() {
            if has_runtime_header(ancestor) {
                return ancestor.to_path_buf();
            }
        }
    }

    if let Some(exe) = exe_candidates.first() {
        if let Some(exe_dir) = exe.parent() {
            return exe_dir.to_path_buf();
        }
    }

    PathBuf::from(".")
}

/// Locate the Bitmunk installation root containing `include/` and built static libraries.
pub fn locate_bitmunk_home() -> PathBuf {
    let env_home = env::var("BITMUNK_HOME").ok().map(PathBuf::from);
    let exe_candidates = current_exe_candidates();
    let cwd = env::current_dir().ok();
    let resolved = resolve_bitmunk_home(env_home, &exe_candidates, cwd);
    if has_runtime_header(&resolved) {
        return resolved;
    }
    for ancestor in Path::new(env!("CARGO_MANIFEST_DIR")).ancestors() {
        if has_runtime_header(ancestor) {
            return ancestor.to_path_buf();
        }
    }
    resolved
}

fn resolve_toolchain(
    home: PathBuf,
    exe_candidates: &[PathBuf],
    require_ai: bool,
    static_musl: bool,
) -> Result<ToolchainPaths, String> {
    let include_dir = home.join("include");
    if !include_dir.join("bitmunk_rt.h").is_file() {
        return Err(format!(
            "cannot find bitmunk_rt.h in `{}`; set BITMUNK_HOME to your Bitmunk installation directory",
            include_dir.display()
        ));
    }

    let mut search_dirs: Vec<PathBuf> = Vec::new();
    let mut push_unique = |dir: PathBuf| {
        if !search_dirs.contains(&dir) {
            search_dirs.push(dir);
        }
    };

    if static_musl {
        push_unique(home.join("lib").join("musl"));
        push_unique(
            home.join("runtime")
                .join("target")
                .join("x86_64-unknown-linux-musl")
                .join("release"),
        );
        push_unique(
            home.join("runtime")
                .join("target")
                .join("x86_64-unknown-linux-musl")
                .join("debug"),
        );
        push_unique(
            home.join("target")
                .join("x86_64-unknown-linux-musl")
                .join("release"),
        );
        push_unique(
            home.join("target")
                .join("x86_64-unknown-linux-musl")
                .join("debug"),
        );
    } else {
        // Standard release archive layout: <home>/lib/libbitmunk_{rt,ai}.a
        push_unique(home.join("lib"));

        for exe in exe_candidates {
            if let Some(exe_dir) = exe.parent() {
                push_unique(exe_dir.to_path_buf());
                if let Some(parent) = exe_dir.parent() {
                    push_unique(parent.join("lib"));
                }
            }
        }

        // Split runtime workspace and legacy/flat build outputs
        push_unique(home.join("runtime").join("target").join("release"));
        push_unique(home.join("runtime").join("target").join("debug"));
        push_unique(home.join("target").join("release"));
        push_unique(home.join("target").join("debug"));
        push_unique(home.clone());
    }

    let mut rt_lib = None;
    let mut ai_lib = None;

    for dir in &search_dirs {
        let rt_cand = dir.join("libbitmunk_rt.a");
        if rt_lib.is_none() && rt_cand.is_file() {
            rt_lib = Some(rt_cand);
        }
        let ai_cand = dir.join("libbitmunk_ai.a");
        if ai_lib.is_none() && ai_cand.is_file() {
            ai_lib = Some(ai_cand);
        }
    }

    let build_hint = if static_musl {
        "make runtime-musl` or `cargo build --release --target x86_64-unknown-linux-musl --manifest-path runtime/Cargo.toml"
    } else {
        "make` / `cargo build --release --manifest-path runtime/Cargo.toml"
    };

    let rt_lib = rt_lib.ok_or_else(|| {
        format!(
            "cannot find libbitmunk_rt.a under `{}` (static_musl={}). Run `{}`",
            home.display(),
            static_musl,
            build_hint
        )
    })?;

    if require_ai && ai_lib.is_none() {
        return Err(format!(
            "program uses AI capabilities but libbitmunk_ai.a was not found under `{}` (static_musl={}). Run `{}`",
            home.display(),
            static_musl,
            build_hint
        ));
    }

    Ok(ToolchainPaths {
        home,
        include_dir,
        rt_lib,
        ai_lib,
    })
}

/// Locate `include/bitmunk_rt.h`, `libbitmunk_rt.a`, and optional `libbitmunk_ai.a`.
pub fn locate_toolchain(require_ai: bool) -> Result<ToolchainPaths, String> {
    locate_toolchain_for_target(require_ai, false)
}

/// Locate runtime headers and static archives for host or `x86_64-unknown-linux-musl` static builds.
pub fn locate_toolchain_for_target(
    require_ai: bool,
    static_musl: bool,
) -> Result<ToolchainPaths, String> {
    let home = locate_bitmunk_home();
    let exe_candidates = current_exe_candidates();
    resolve_toolchain(home, &exe_candidates, require_ai, static_musl)
}

/// Resolve the logical project directory for either a directory path or a `.bm` file path.
pub fn resolve_project_dir(path: &Path) -> PathBuf {
    let abs = absolutize(path);
    if abs.is_file() {
        abs.parent().unwrap_or(Path::new(".")).to_path_buf()
    } else {
        abs
    }
}

/// Resolve `path` to an absolute path without requiring it to exist yet.
pub fn absolutize(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    }
}

/// Determine whether a project directory represents a library crate (has `src/lib.bm` and no `src/main.bm`).
pub fn is_lib_project(path: &Path) -> bool {
    if path.is_file() {
        return path
            .file_name()
            .and_then(|n| n.to_str())
            .map(|n| n == "lib.bm")
            .unwrap_or(false);
    }
    !path.join("src").join("main.bm").is_file() && path.join("src").join("lib.bm").is_file()
}

/// Infer a safe binary/package name from a path and optional manifest.
pub fn infer_package_name(path: &Path, manifest: Option<&AcornManifest>) -> String {
    if let Some(m) = manifest {
        let trimmed = m.name.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    if path.is_file() {
        return path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("app")
            .to_string();
    }
    let abs = absolutize(path);
    abs.file_name()
        .and_then(|s| s.to_str())
        .map(sanitize_pkg_name)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "app".to_string())
}

pub fn sanitize_pkg_name(raw: &str) -> String {
    let out: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = out.trim_matches(|c| c == '_' || c == '-');
    if trimmed.is_empty() {
        "app".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Return the default output binary path for a build target.
pub fn default_output_binary(target: &Path, manifest: Option<&AcornManifest>) -> PathBuf {
    let name = infer_package_name(target, manifest);
    let proj_dir = resolve_project_dir(target);
    proj_dir.join("target").join(name)
}

/// Return the absolute path to `<proj_dir>/.bitmunk/liveness.json`.
pub fn liveness_json_path(target: &Path) -> PathBuf {
    resolve_project_dir(target)
        .join(".bitmunk")
        .join("liveness.json")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_root(label: &str) -> PathBuf {
        let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = env::temp_dir().join(format!(
            "bm_paths_test_{label}_{}_{}",
            std::process::id(),
            id
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn resolves_standard_release_bundle_layout() {
        let root = temp_root("release_bundle");
        fs::create_dir_all(root.join("bin")).unwrap();
        fs::create_dir_all(root.join("lib")).unwrap();
        fs::create_dir_all(root.join("include")).unwrap();
        fs::write(root.join("bin/bitmunk"), "").unwrap();
        fs::write(root.join("lib/libbitmunk_rt.a"), "").unwrap();
        fs::write(root.join("lib/libbitmunk_ai.a"), "").unwrap();
        fs::write(root.join("include/bitmunk_rt.h"), "").unwrap();

        let exe = root.join("bin/bitmunk");
        let home = resolve_bitmunk_home(None, std::slice::from_ref(&exe), None);
        assert_eq!(home, root);

        let tc = resolve_toolchain(home, std::slice::from_ref(&exe), true, false).expect("toolchain");
        assert_eq!(tc.include_dir, root.join("include"));
        assert_eq!(tc.rt_lib, root.join("lib/libbitmunk_rt.a"));
        assert_eq!(tc.ai_lib, Some(root.join("lib/libbitmunk_ai.a")));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn resolves_flat_bundle_and_env_override() {
        let flat = temp_root("flat_bundle");
        fs::create_dir_all(flat.join("include")).unwrap();
        fs::write(flat.join("bitmunk"), "").unwrap();
        fs::write(flat.join("libbitmunk_rt.a"), "").unwrap();
        fs::write(flat.join("include/bitmunk_rt.h"), "").unwrap();

        let exe = flat.join("bitmunk");
        let home = resolve_bitmunk_home(None, std::slice::from_ref(&exe), None);
        assert_eq!(home, flat);
        let tc = resolve_toolchain(home, std::slice::from_ref(&exe), false, false).expect("flat toolchain");
        assert_eq!(tc.rt_lib, flat.join("libbitmunk_rt.a"));
        assert_eq!(tc.ai_lib, None);

        let override_home = temp_root("env_override");
        fs::create_dir_all(override_home.join("include")).unwrap();
        fs::create_dir_all(override_home.join("lib")).unwrap();
        fs::write(override_home.join("include/bitmunk_rt.h"), "").unwrap();
        fs::write(override_home.join("lib/libbitmunk_rt.a"), "").unwrap();

        let resolved = resolve_bitmunk_home(Some(override_home.clone()), &[exe], None);
        assert_eq!(resolved, override_home);

        let _ = fs::remove_dir_all(&flat);
        let _ = fs::remove_dir_all(&override_home);
    }
}
