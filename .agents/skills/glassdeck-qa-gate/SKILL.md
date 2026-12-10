---
name: glassdeck-qa-gate
description: >-
  Mandatory pre-completion quality gate for all GlassDeck Work Packages. Enforces cargo fmt,
  clippy -D warnings, workspace tests with WGSL validation, PowerShell architectural audit
  script, >= 70% core/widgets coverage target, and structured execution reporting. Load before
  finishing or reporting completion of any Work Package.
---

# GlassDeck Quality Assurance Gate

Before marking **any** Work Package complete or presenting a final implementation report, you MUST execute every applicable check below and report the actual command outputs.

---

## 1. Mandatory Pre-Report Checklist

Run these commands from the workspace root in order:

1. **Formatting Check:**
   ```powershell
   cargo fmt --check
   ```
2. **Strict Linting (Zero Warnings):**
   ```powershell
   cargo clippy --workspace --all-targets -- -D warnings
   ```
3. **Workspace Tests (Including Headless `naga` WGSL Validation):**
   ```powershell
   cargo test --workspace
   ```
4. **GlassDeck Architectural & Safety Audit Script:**
   ```powershell
   powershell -ExecutionPolicy Bypass -File .agents/skills/glassdeck-qa-gate/scripts/audit_rules.ps1
   ```
5. **Line Coverage Target (`>= 70%` for `glassdeck-core` and `glassdeck-widgets`):**
   - When `cargo-llvm-cov` is installed:
     ```powershell
     cargo llvm-cov --package glassdeck-core --package glassdeck-widgets --summary-only
     ```
   - If `cargo-llvm-cov` is not installed in the environment, explicitly note it under **Known Issues / Environment Gaps** — never fabricate coverage percentages.

---

## 2. What `audit_rules.ps1` Enforces

The audit script scans `crates/` (and exits `0` cleanly if `crates/` does not exist yet) and fails with exit code `1` if it detects:
- Any reference to `Shell_TrayWnd` (Taskbar interference prohibition).
- Any reference to `SetWindowsHookEx` or `CreateRemoteThread` (global hook / DLL injection prohibition).
- Any reference to `cmd.exe` (shell command execution prohibition).
- Any `unsafe` block/function outside `crates/glassdeck-win32/` (with the sole exception of a documented `// SAFETY:` DirectComposition/wgpu surface bridge inside `crates/glassdeck-render/`).
- Any `.unwrap()` or `.expect(` in non-test production Rust code (best-effort static scan excluding `tests/`, `*_test.rs`, and `#[cfg(test)]` blocks).

---

## 3. Mandatory Structured Execution Report

Every Work Package completion report MUST include all of the following sections:

1. **Files Created** (full workspace-relative or absolute paths).
2. **Files Modified** (summary of changes per file).
3. **Implemented Features & Invariants Verified** (mapped to SRS/SADD/ERD requirements).
4. **Verification Commands & Actual Outputs** (paste exact exit codes and key output lines — never claim a command passed without running it).
5. **Known Issues / Blockers** (honest accounting of any gaps, missing tools, or edge cases).
6. **Remaining Tasks** (concrete next steps for subsequent Work Packages).
7. **Potential Risks** (performance, Win11 24H2 compatibility, packaging size, or dependency risks).
