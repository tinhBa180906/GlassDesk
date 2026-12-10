# GlassDesk Architectural & Safety Audit Script
# Scans crates/ for forbidden Win32 APIs, unsafe boundary violations, and unwrap/expect in production Rust code.

[CmdletBinding()]
param(
    [string]$CratesDir = "crates"
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

Write-Host "=== GlassDesk QA Audit Gate ==="

if (-not (Test-Path -LiteralPath $CratesDir -PathType Container)) {
    Write-Host "No crates/ directory yet -- skipped cleanly"
    exit 0
}

$rsFiles = @(Get-ChildItem -Path $CratesDir -Recurse -Filter "*.rs" -File)
if ($rsFiles.Count -eq 0) {
    Write-Host "No .rs files found under $CratesDir/ -- skipped cleanly"
    exit 0
}

$violations = New-Object System.Collections.Generic.List[string]

function Add-Violation {
    param([string]$Rule, [string]$File, [int]$Line, [string]$Snippet)
    $violations.Add("[$Rule] ${File}:${Line} -> $($Snippet.Trim())")
}

foreach ($file in $rsFiles) {
    $fullPath = $file.FullName
    $relPath = $fullPath.Replace((Get-Location).Path + "\", "").Replace("\", "/")
    $lines = Get-Content -LiteralPath $fullPath

    $isWin32Crate = $relPath -match "^crates/glassdesk-win32/"
    $isRenderSurfaceBridge = $relPath -eq "crates/glassdesk-render/src/context.rs"
    $isTestFile = ($relPath -match "/tests/") -or ($relPath -match "_test\.rs$") -or ($relPath -match "_tests\.rs$")

    $inCfgTest = $false
    $cfgTestBraceDepth = 0
    $awaitingCfgTestBlock = $false

    for ($i = 0; $i -lt $lines.Count; $i++) {
        $lineNum = $i + 1
        $rawLine = $lines[$i]

        # Strip single-line comments for code checks (best-effort)
        $codeLine = $rawLine -replace "//.*$", ""

        # Track #[cfg(test)] blocks (best-effort brace depth tracking)
        if (-not $inCfgTest) {
            if ($codeLine -match "#\[\s*cfg\s*\(\s*test\s*\)\s*\]") {
                $awaitingCfgTestBlock = $true
            }
            if ($awaitingCfgTestBlock -and $codeLine -match "\{") {
                $inCfgTest = $true
                $awaitingCfgTestBlock = $false
                $opens = ([regex]::Matches($codeLine, "\{")).Count
                $closes = ([regex]::Matches($codeLine, "\}")).Count
                $cfgTestBraceDepth = $opens - $closes
                if ($cfgTestBraceDepth -le 0) {
                    $inCfgTest = $false
                    $cfgTestBraceDepth = 0
                }
            }
        }
        else {
            $opens = ([regex]::Matches($codeLine, "\{")).Count
            $closes = ([regex]::Matches($codeLine, "\}")).Count
            $cfgTestBraceDepth += ($opens - $closes)
            if ($cfgTestBraceDepth -le 0) {
                $inCfgTest = $false
                $cfgTestBraceDepth = 0
            }
        }

        # 1. Forbidden Shell_TrayWnd reference (anywhere, including comments/strings)
        if ($rawLine -match "Shell_TrayWnd") {
            Add-Violation -Rule "NO_SHELL_TRAYWND" -File $relPath -Line $lineNum -Snippet $rawLine
        }

        # 2. Forbidden SetWindowsHookEx or CreateRemoteThread
        if ($codeLine -match "\bSetWindowsHookEx[AW]?\b" -or $codeLine -match "\bCreateRemoteThread(Ex)?\b") {
            Add-Violation -Rule "NO_HOOK_OR_INJECTION" -File $relPath -Line $lineNum -Snippet $rawLine
        }

        # 3. Forbidden cmd.exe reference
        if ($codeLine -match "cmd\.exe") {
            Add-Violation -Rule "NO_CMD_EXE" -File $relPath -Line $lineNum -Snippet $rawLine
        }

        # 4. Unsafe boundary check
        # Ignore #![forbid(unsafe_code)] and #[allow/deny/warn(unsafe_code)] attributes
        if ($codeLine -match "\bunsafe\b" -and $codeLine -notmatch "unsafe_code") {
            if (-not $isWin32Crate) {
                if ($isRenderSurfaceBridge) {
                    # Allow only if preceded within 3 lines by a // SAFETY: comment
                    $hasSafetyComment = $false
                    $startCheck = [Math]::Max(0, $i - 3)
                    for ($j = $startCheck; $j -le $i; $j++) {
                        if ($lines[$j] -match "//\s*SAFETY:") {
                            $hasSafetyComment = $true
                            break
                        }
                    }
                    if (-not $hasSafetyComment) {
                        Add-Violation -Rule "UNDOCUMENTED_RENDER_UNSAFE" -File $relPath -Line $lineNum -Snippet $rawLine
                    }
                }
                else {
                    Add-Violation -Rule "UNSAFE_OUTSIDE_WIN32" -File $relPath -Line $lineNum -Snippet $rawLine
                }
            }
        }

        # 5. Best-effort check for .unwrap() or .expect( in non-test production code
        if (-not $isTestFile -and -not $inCfgTest) {
            if ($codeLine -match "\.unwrap\s*\(" -or $codeLine -match "\.expect\s*\(") {
                Add-Violation -Rule "NO_PROD_UNWRAP_EXPECT" -File $relPath -Line $lineNum -Snippet $rawLine
            }
        }
    }
}

Write-Host "Scanned $($rsFiles.Count) Rust file(s) under $CratesDir/."

if ($violations.Count -gt 0) {
    Write-Host ""
    Write-Host "AUDIT FAILED: $($violations.Count) violation(s) detected:" -ForegroundColor Red
    foreach ($v in $violations) {
        Write-Host "  - $v" -ForegroundColor Red
    }
    exit 1
}

Write-Host "AUDIT PASSED: 0 violations detected." -ForegroundColor Green
exit 0
