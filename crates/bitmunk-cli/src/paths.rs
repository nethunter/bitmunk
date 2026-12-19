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

/// Locate the Bitmunk installation root containing `include/` and built static libraries.
pub fn locate_bitmunk_home() -> PathBuf {
    if let Ok(env_home) = env::var("BITMUNK_HOME") {
        let p = PathBuf::from(env_home);
        if p.join("include").join("bitmunk_rt.h").is_file() {
            return p;
        }
    }

    if let Ok(exe) = env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            // Typical layout: <home>/target/{release,debug}/{bitmunk,acorn}
            if let Some(target_dir) = exe_dir.parent() {
                if let Some(root) = target_dir.parent() {
                    if root.join("include").join("bitmunk_rt.h").is_file() {
                        return root.to_path_buf();
                    }
                }
            }
            // Flat bundle layout: <home>/{bitmunk,acorn}, <home>/include/bitmunk_rt.h
            if exe_dir.join("include").join("bitmunk_rt.h").is_file() {
                return exe_dir.to_path_buf();
            }
        }
    }

    PathBuf::from("/home/antigravity/bitmunk")
}

/// Locate `include/bitmunk_rt.h`, `libbitmunk_rt.a`, and optional `libbitmunk_ai.a`.
pub fn locate_toolchain(require_ai: bool) -> Result<ToolchainPaths, String> {
    let home = locate_bitmunk_home();
    let include_dir = home.join("include");
    if !include_dir.join("bitmunk_rt.h").is_file() {
        return Err(format!(
            "cannot find bitmunk_rt.h in `{}`; set BITMUNK_HOME",
            include_dir.display()
        ));
    }

    let mut search_dirs: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            search_dirs.push(exe_dir.to_path_buf());
        }
    }
    search_dirs.push(home.join("target").join("release"));
    search_dirs.push(home.join("target").join("debug"));
    search_dirs.push(PathBuf::from("/home/antigravity/bitmunk/target/release"));
    search_dirs.push(PathBuf::from("/home/antigravity/bitmunk/target/debug"));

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

    let rt_lib = rt_lib.ok_or_else(|| {
        format!(
            "cannot find libbitmunk_rt.a (searched release/debug under `{}`). Build with `cargo build --release -p bitmunk-runtime -p bitmunk-ai -p bitmunk-cli`",
            home.display()
        )
    })?;

    if require_ai && ai_lib.is_none() {
        return Err(format!(
            "program uses AI capabilities but libbitmunk_ai.a was not found under `{}`. Build with `cargo build --release -p bitmunk-ai`",
            home.display()
        ));
    }

    Ok(ToolchainPaths {
        home,
        include_dir,
        rt_lib,
        ai_lib,
    })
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
