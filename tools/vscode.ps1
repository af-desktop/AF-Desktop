#requires -Version 5.1
# VS Code 与本地验收共用的 Debug 构建与符号同步脚本（复用仓库锁定工具链）。
[CmdletBinding()]
param(
    [ValidateSet('Debug', 'af-desktop', 'af-cli', 'af-runtime', 'af-settings', 'af-host', 'af-render-offscreen', 'Check')]
    [string] $Target = 'Debug',
    [switch] $AllowRunning
)

$ErrorActionPreference = 'Stop'
if (-not $env:AFD_RUST_DEV_ROOT) {
    $env:AFD_RUST_DEV_ROOT = [Environment]::GetEnvironmentVariable('AFD_RUST_DEV_ROOT', 'User')
}
if (-not $env:AFMB_RUST_DEV_ROOT) {
    $env:AFMB_RUST_DEV_ROOT = [Environment]::GetEnvironmentVariable('AFMB_RUST_DEV_ROOT', 'User')
}
if ($PSVersionTable.PSVersion.Major -lt 7) {
    $devRootHint = if ($env:AFD_RUST_DEV_ROOT) { $env:AFD_RUST_DEV_ROOT } else { $env:AFMB_RUST_DEV_ROOT }
    $pwsh = if ($devRootHint -and (Test-Path -LiteralPath "$devRootHint\pwsh\pwsh.exe")) {
        "$devRootHint\pwsh\pwsh.exe"
    } else {
        (Get-Command pwsh.exe -ErrorAction Stop).Source
    }
    $forward = @('-NoProfile', '-File', $PSCommandPath, '-Target', $Target)
    if ($AllowRunning) {
        $forward += '-AllowRunning'
    }
    & $pwsh @forward
    exit $LASTEXITCODE
}

. "$PSScriptRoot/rust-env.ps1"
$repoRoot = Split-Path -Parent $PSScriptRoot

if ($Target -eq 'Check') {
    & "$PSScriptRoot/dev.ps1" -Action Check
    if (-not $?) { exit 1 }
    exit 0
}

$pin = [regex]::Match(
    (Get-Content -LiteralPath (Join-Path $repoRoot 'rust-toolchain.toml') -Raw),
    '(?m)^channel = "(?<version>\d+\.\d+\.\d+)"\r?$'
)
if (-not $pin.Success) {
    throw 'rust-toolchain.toml 必须固定到具体 Rust 版本。'
}
$toolchain = "$($pin.Groups['version'].Value)-x86_64-pc-windows-msvc"
$cargo = $afdCargo
if (-not $cargo -or -not (Test-Path -LiteralPath $cargo -PathType Leaf)) {
    throw '找不到 cargo.exe，请先执行 tools/dev.ps1 -Action Bootstrap。'
}

$debugDir = Join-Path $repoRoot 'artifacts\debug'
$sourceDir = Join-Path $afdTargetDir 'debug'
$targetSpecs = if ($Target -eq 'Debug') {
    @(
        @{ Package = 'af-desktop';  ExeName = 'AF-Desktop' },
        @{ Package = 'af-runtime';  ExeName = 'af-runtime' },
        @{ Package = 'af-host';     ExeName = 'af-host' },
        @{ Package = 'af-settings'; ExeName = 'af-settings' },
        @{ Package = 'af-cli';      ExeName = 'af-cli' }
    )
} elseif ($Target -eq 'af-desktop') {
    @(@{ Package = 'af-desktop'; ExeName = 'AF-Desktop' })
} elseif ($Target -eq 'af-render-offscreen') {
    @(@{ Package = 'af-render'; ExeName = 'offscreen' })
} else {
    @(@{ Package = $Target; ExeName = $Target })
}
if ($Target -eq 'af-render-offscreen') {
    $sourceDir = Join-Path $sourceDir 'examples'
}

$exeNames = @($targetSpecs | ForEach-Object { $_.ExeName })
$lockedNames = [System.Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
$running = Get-Process -Name $exeNames -ErrorAction SilentlyContinue
foreach ($proc in $running) {
    $procPath = try { [IO.Path]::GetFullPath($proc.Path) } catch { '' }
    foreach ($name in $exeNames) {
        $srcExe = [IO.Path]::GetFullPath((Join-Path $sourceDir "$name.exe"))
        $dstExe = [IO.Path]::GetFullPath((Join-Path $debugDir "$name.exe"))
        if ($procPath -eq $srcExe -or $procPath -eq $dstExe) {
            [void]$lockedNames.Add($name)
        }
    }
}

if ($lockedNames.Count -gt 0 -and -not $AllowRunning) {
    $details = ($running | Where-Object { $lockedNames.Contains($_.ProcessName) } |
        ForEach-Object { "PID $($_.Id) $($_.Path)" }) -join [Environment]::NewLine
    throw "调试程序仍在运行，请先停止调试或退出进程后重试（媒体栏可按 Ctrl+Shift+F12 退出）：`n$details"
}

$toBuild = @($targetSpecs | Where-Object { -not $lockedNames.Contains($_.ExeName) })
if ($lockedNames.Count -gt 0 -and $AllowRunning) {
    Write-Host "跳过正在运行的调试进程：$($lockedNames -join ', ')"
}
if ($toBuild.Count -eq 0) {
    exit 0
}

$buildArgs = if ($Target -eq 'af-render-offscreen') {
    @("+$toolchain", 'build', '--locked', '--manifest-path', (Join-Path $repoRoot 'Cargo.toml'), '-p', 'af-render', '--example', 'offscreen')
} else {
    $pkgArgs = foreach ($spec in $toBuild) { '-p'; $spec.Package }
    @("+$toolchain", 'build', '--locked', '--manifest-path', (Join-Path $repoRoot 'Cargo.toml')) + $pkgArgs
}
& $cargo @buildArgs
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

# 将最新 .exe 与 .pdb 按需增量同步到固定路径 artifacts/debug，供 VS Code 零等待直接挂载调试。
New-Item -ItemType Directory -Force -Path $debugDir | Out-Null
foreach ($spec in $toBuild) {
    $exeName = $spec.ExeName
    $pdbCandidates = @($exeName.Replace('-', '_') + '.pdb', "$exeName.pdb") | Select-Object -Unique
    $syncFiles = @("$exeName.exe") + $pdbCandidates
    foreach ($file in $syncFiles) {
        $src = Join-Path $sourceDir $file
        $dst = Join-Path $debugDir $file
        if (-not (Test-Path -LiteralPath $src -PathType Leaf)) {
            continue
        }
        $needCopy = $true
        if (Test-Path -LiteralPath $dst -PathType Leaf) {
            $srcInfo = Get-Item -LiteralPath $src
            $dstInfo = Get-Item -LiteralPath $dst
            if ($srcInfo.Length -eq $dstInfo.Length -and $srcInfo.LastWriteTimeUtc -eq $dstInfo.LastWriteTimeUtc) {
                $needCopy = $false
            }
        }
        if ($needCopy) {
            Copy-Item -LiteralPath $src -Destination $dst -Force
        }
    }
}
