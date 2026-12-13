//! Build script for compiling GlassDesk Windows native resources (`glassdesk.rc`)
//! into the `glassdesk` binary without external crates.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    if let Err(err) = run() {
        eprintln!("glassdesk-app build.rs error: {err}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let manifest_dir = env::var_os("CARGO_MANIFEST_DIR")
        .map(PathBuf::from)
        .ok_or_else(|| "CARGO_MANIFEST_DIR is not set".to_string())?;
    let assets_dir = manifest_dir
        .join("..")
        .join("..")
        .join("assets")
        .join("windows");
    let rc_path = assets_dir.join("glassdesk.rc");
    let ico_path = assets_dir.join("glassdesk.ico");
    let manifest_path = assets_dir.join("glassdesk.manifest");

    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={}", rc_path.display());
    println!("cargo:rerun-if-changed={}", ico_path.display());
    println!("cargo:rerun-if-changed={}", manifest_path.display());

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os != "windows" {
        return Ok(());
    }

    if !rc_path.is_file() {
        return Err(format!("missing resource script: {}", rc_path.display()));
    }
    if !ico_path.is_file() {
        return Err(format!("missing icon file: {}", ico_path.display()));
    }
    if !manifest_path.is_file() {
        return Err(format!(
            "missing manifest file: {}",
            manifest_path.display()
        ));
    }

    let out_dir = env::var_os("OUT_DIR")
        .map(PathBuf::from)
        .ok_or_else(|| "OUT_DIR is not set".to_string())?;
    let res_path = out_dir.join("glassdesk.res");

    let rc_exe = find_rc_exe()?;
    let output = Command::new(&rc_exe)
        .arg("/nologo")
        .arg("/I")
        .arg(&assets_dir)
        .arg("/fo")
        .arg(&res_path)
        .arg(&rc_path)
        .output()
        .map_err(|err| format!("failed to execute {}: {err}", rc_exe.display()))?;

    if !output.status.success() {
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "rc.exe failed with status {}: {stdout}{stderr}",
            output.status
        ));
    }

    // Link `.res` ONLY into the `glassdesk` binary so test binaries and llvm-cov stay unaffected.
    println!("cargo:rustc-link-arg-bin=glassdesk={}", res_path.display());
    Ok(())
}

fn find_rc_exe() -> Result<PathBuf, String> {
    if let Some(rc_env) = env::var_os("RC") {
        let candidate = PathBuf::from(rc_env);
        if candidate.is_file() {
            return Ok(candidate);
        }
    }

    if let Some(path_env) = env::var_os("PATH") {
        for dir in env::split_paths(&path_env) {
            let candidate = dir.join("rc.exe");
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }

    let mut kit_roots = Vec::new();
    if let Some(pf86) = env::var_os("ProgramFiles(x86)") {
        kit_roots.push(
            PathBuf::from(pf86)
                .join("Windows Kits")
                .join("10")
                .join("bin"),
        );
    }
    kit_roots.push(PathBuf::from(r"C:\Program Files (x86)\Windows Kits\10\bin"));

    for root in kit_roots {
        if let Some(found) = scan_windows_kits_bin(&root) {
            return Ok(found);
        }
    }

    Err(
        "unable to locate Windows SDK rc.exe (checked RC env, PATH, and Windows Kits\\10\\bin)"
            .into(),
    )
}

fn scan_windows_kits_bin(root: &Path) -> Option<PathBuf> {
    let entries = fs::read_dir(root).ok()?;
    let mut versions: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    versions.sort_by(|a, b| b.file_name().cmp(&a.file_name()));

    for ver_dir in versions {
        let candidate = ver_dir.join("x64").join("rc.exe");
        if candidate.is_file() {
            return Some(candidate);
        }
    }

    let direct = root.join("x64").join("rc.exe");
    if direct.is_file() {
        return Some(direct);
    }

    None
}
