use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use bitmunk_cli::acorn::{
    cmd_add, cmd_lock, format_acorn_bm, scaffold_project, verify_project,
};
use bitmunk_cli::paths::{is_lib_project, locate_bitmunk_home, sanitize_pkg_name};
use bitmunk_sema::{check_project, parse_acorn_bm, AcornManifest, ArchConfig, CheckOptions, DepSpec};

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn make_temp_dir(label: &str) -> PathBuf {
    let id = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let dir = std::env::temp_dir().join(format!("bm_cli_test_{label}_{pid}_{id}"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

#[test]
fn format_acorn_bm_round_trips_manifest() {
    let manifest = AcornManifest {
        name: "billing".to_string(),
        version: "1.2.3".to_string(),
        ai_profile: Some("none".to_string()),
        arch: ArchConfig {
            max_file_lines: 400,
            max_fn_lines: 80,
            max_file_ast_nodes: 2500,
            max_clone_stmts: 6,
        },
        deps: vec![
            DepSpec {
                name: "auth".to_string(),
                path: Some("../auth".to_string()),
                git: None,
                allow_uses: vec!["net".to_string(), "io".to_string()],
            },
            DepSpec {
                name: "math".to_string(),
                path: Some("../math".to_string()),
                git: None,
                allow_uses: vec![],
            },
        ],
    };

    let bm = format_acorn_bm(&manifest);
    let parsed = parse_acorn_bm(&bm, "acorn.bm").expect("parse formatted acorn.bm");
    assert_eq!(parsed.name, "billing");
    assert_eq!(parsed.version, "1.2.3");
    assert_eq!(parsed.ai_profile.as_deref(), Some("none"));
    assert_eq!(parsed.arch.max_file_lines, 400);
    assert_eq!(parsed.arch.max_fn_lines, 80);
    assert_eq!(parsed.arch.max_file_ast_nodes, 2500);
    assert_eq!(parsed.arch.max_clone_stmts, 6);
    assert_eq!(parsed.deps.len(), 2);
    assert_eq!(parsed.deps[0].allow_uses, vec!["io", "net"]);
    assert!(parsed.deps[1].allow_uses.is_empty());
}

#[test]
fn scaffold_binary_and_lib_pass_sema() {
    let bin_dir = make_temp_dir("scaffold_bin");
    let pkg = scaffold_project(&bin_dir, false, true).expect("scaffold bin");
    assert!(!pkg.is_empty());
    assert!(bin_dir.join("acorn.bm").is_file());
    assert!(bin_dir.join("acorn.lock.json").is_file());
    assert!(bin_dir.join("src/main.bm").is_file());
    assert!(!is_lib_project(&bin_dir));

    let checked = check_project(&bin_dir, &CheckOptions::default());
    assert!(
        !checked.has_errors(),
        "scaffolded binary failed sema:\n{}",
        checked.diagnostics_json()
    );
    assert!(!checked.uses_ai);

    let lib_dir = make_temp_dir("scaffold_lib");
    scaffold_project(&lib_dir, true, true).expect("scaffold lib");
    assert!(lib_dir.join("src/lib.bm").is_file());
    assert!(is_lib_project(&lib_dir));
    let checked_lib = check_project(
        &lib_dir,
        &CheckOptions {
            is_lib: true,
            ..CheckOptions::default()
        },
    );
    assert!(
        !checked_lib.has_errors(),
        "scaffolded lib failed sema:\n{}",
        checked_lib.diagnostics_json()
    );

    let _ = fs::remove_dir_all(&bin_dir);
    let _ = fs::remove_dir_all(&lib_dir);
}

#[test]
fn acorn_add_lock_verify_and_tamper_detection() {
    let root = make_temp_dir("acorn_verify");
    let app_dir = root.join("app");
    let dep_dir = root.join("mathlib");
    fs::create_dir_all(&app_dir).unwrap();
    fs::create_dir_all(&dep_dir).unwrap();

    scaffold_project(&app_dir, false, true).expect("scaffold app");
    scaffold_project(&dep_dir, true, true).expect("scaffold dep");

    assert_eq!(cmd_add(&app_dir, "mathlib", "../mathlib", vec![], false), 0);
    let diags = verify_project(&app_dir);
    assert!(
        diags.is_empty(),
        "expected clean verify, got: {:?}",
        diags
    );

    // Tamper with dependency file -> must report E_LOCKFILE_MISMATCH
    let dep_lib = dep_dir.join("src/lib.bm");
    let orig = fs::read_to_string(&dep_lib).unwrap();
    fs::write(&dep_lib, format!("{orig}\n")).unwrap();

    let tamper_diags = verify_project(&app_dir);
    assert!(
        tamper_diags.iter().any(|d| d.code == "E_LOCKFILE_MISMATCH"),
        "expected E_LOCKFILE_MISMATCH, got: {:?}",
        tamper_diags
    );

    // Re-lock clears mismatch
    assert_eq!(cmd_lock(&app_dir, false), 0);
    assert!(verify_project(&app_dir).is_empty());

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn acorn_verify_detects_disallowed_dep_capability() {
    let root = make_temp_dir("acorn_cap");
    let app_dir = root.join("app");
    let dep_dir = root.join("netdep");
    fs::create_dir_all(&app_dir).unwrap();
    fs::create_dir_all(dep_dir.join("src")).unwrap();

    scaffold_project(&app_dir, false, true).expect("scaffold app");
    fs::write(
        dep_dir.join("acorn.bm"),
        "Package { name: \"netdep\", version: \"0.1.0\", ai_profile: \"none\", arch: Arch { max_file_lines: 500, max_fn_lines: 100 }, deps: [] }\n",
    )
    .unwrap();
    fs::write(
        dep_dir.join("src/lib.bm"),
        r#"module lib uses { net }

pub fn ping() -> Int {
    return 1;
}

test "ping returns 1" {
    assert_eq(ping(), 1);
}
"#,
    )
    .unwrap();

    assert_eq!(cmd_add(&app_dir, "netdep", "../netdep", vec![], false), 0);
    let diags = verify_project(&app_dir);
    assert!(
        diags.iter().any(|d| d.code == "E_DEP_CAPABILITY_VIOLATION"),
        "expected E_DEP_CAPABILITY_VIOLATION, got: {:?}",
        diags
    );

    // Granting net capability resolves violation
    assert_eq!(
        cmd_add(&app_dir, "netdep", "../netdep", vec!["net".to_string()], false),
        0
    );
    let clean_diags = verify_project(&app_dir);
    assert!(
        clean_diags.is_empty(),
        "expected clean verify after granting net, got: {:?}",
        clean_diags
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn path_helpers_work() {
    let home = locate_bitmunk_home();
    assert!(home.join("include/bitmunk_rt.h").is_file());
    assert_eq!(sanitize_pkg_name("my app!"), "my_app");
    assert_eq!(sanitize_pkg_name("bitmunk-cli"), "bitmunk-cli");
    assert_eq!(sanitize_pkg_name("___"), "app");
}
