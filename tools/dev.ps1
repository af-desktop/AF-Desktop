#requires -Version 7.0
# 统一安装锁定工具链并执行分层检查（Docs/Quick/Check/Full）。

[CmdletBinding()]
param(
    [ValidateSet('Bootstrap', 'Quick', 'Docs', 'Check', 'Full')]
    [string] $Action = 'Check',
    [string] $Package = '',
    [switch] $SyncVscode
)

$ErrorActionPreference = 'Stop'
$repoRoot = Split-Path -Parent $PSScriptRoot

function Test-DocLinks([string] $Root) {
    $files = [System.Collections.Generic.List[string]]::new()
    foreach ($top in @('AGENTS.md', 'CHANGELOG.md', 'CONTRIBUTING.md', 'README.md', 'README.en-US.md', 'SECURITY.md', 'THIRD-PARTY-NOTICES.md')) {
        $p = Join-Path $Root $top
        if (Test-Path -LiteralPath $p -PathType Leaf) {
            $files.Add($p)
        }
    }
    $docsDir = Join-Path $Root 'docs'
    if (Test-Path -LiteralPath $docsDir -PathType Container) {
        Get-ChildItem -LiteralPath $docsDir -Recurse -File -Filter '*.md' | ForEach-Object {
            $files.Add($_.FullName)
        }
    }

    $broken = [System.Collections.Generic.List[string]]::new()
    $checkedLinks = 0
    $linkRegex = [regex]'!?\[[^\]]*\]\((?<target>[^)\r\n]+)\)'

    foreach ($file in $files) {
        $lines = Get-Content -LiteralPath $file -Encoding utf8
        $inFence = $false
        $baseDir = Split-Path -Parent $file
        for ($i = 0; $i -lt $lines.Count; $i++) {
            $line = $lines[$i]
            if ($line -match '^\s*(`{3,}|~{3,})') {
                $inFence = -not $inFence
                continue
            }
            if ($inFence) { continue }

            foreach ($m in $linkRegex.Matches($line)) {
                $rawTarget = $m.Groups['target'].Value.Trim()
                if ($rawTarget.StartsWith('<') -and $rawTarget.EndsWith('>')) {
                    $rawTarget = $rawTarget.Substring(1, $rawTarget.Length - 2).Trim()
                }
                $targetPath = ($rawTarget -split '\s+', 2)[0]
                if (
                    [string]::IsNullOrWhiteSpace($targetPath) -or
                    $targetPath.StartsWith('#') -or
                    $targetPath -match '^(https?|mailto|file|conversation):'
                ) {
                    continue
                }

                $checkedLinks++
                $pathOnly = ($targetPath -split '#', 2)[0]
                if ([string]::IsNullOrWhiteSpace($pathOnly)) { continue }

                $decoded = [Uri]::UnescapeDataString($pathOnly)
                $resolved = Join-Path $baseDir $decoded
                if (-not (Test-Path -LiteralPath $resolved)) {
                    $relFile = [IO.Path]::GetRelativePath($Root, $file)
                    $broken.Add("${relFile}:$($i + 1) -> $targetPath")
                }
            }
        }
    }

    if ($broken.Count -gt 0) {
        $detail = ($broken | ForEach-Object { "  - $_" }) -join [Environment]::NewLine
        throw "文档相对链接检查失败（发现 $($broken.Count) 处死链）：`n$detail"
    }
    Write-Host "Docs link check passed: $($files.Count) files, $checkedLinks relative links."
}

if ($Action -eq 'Docs') {
    Test-DocLinks -Root $repoRoot
    return
}

. "$PSScriptRoot/rust-env.ps1"

$target = 'x86_64-pc-windows-msvc'
$pin = [regex]::Match(
    (Get-Content -LiteralPath (Join-Path $repoRoot 'rust-toolchain.toml') -Raw),
    '(?m)^channel = "(?<version>\d+\.\d+\.\d+)"\r?$'
)
if (-not $pin.Success) {
    throw 'rust-toolchain.toml 必须固定到具体 Rust 版本。'
}
$toolchain = "$($pin.Groups['version'].Value)-$target"
$rustup = $afdRustup
$cargo = $afdCargo

function Invoke-Checked([string] $Program, [string[]] $Arguments) {
    & $Program @Arguments
    if ($LASTEXITCODE -ne 0) {
        throw "$(Split-Path -Leaf $Program) $($Arguments -join ' ') 退出码为 $LASTEXITCODE。"
    }
}

Push-Location -LiteralPath $repoRoot
try {
    if ($Action -eq 'Bootstrap') {
        if (-not $rustup -or -not (Test-Path -LiteralPath $rustup -PathType Leaf)) {
            $downloadDir = Join-Path $devRoot 'downloads'
            New-Item -ItemType Directory -Force -Path $downloadDir | Out-Null
            $installer = Join-Path $downloadDir 'rustup-init.exe'
            $url = "https://static.rust-lang.org/rustup/dist/$target/rustup-init.exe"
            $response = Invoke-WebRequest -Uri "$url.sha256" -TimeoutSec 60
            $checksum = if ($response.Content -is [byte[]]) {
                [Text.Encoding]::UTF8.GetString($response.Content)
            } else {
                $response.Content
            }
            $expected = [regex]::Match($checksum, '^\s*(?<hash>[a-fA-F0-9]{64})\b')
            if (-not $expected.Success) {
                throw 'Rustup SHA-256 文件格式无效。'
            }
            Invoke-WebRequest -Uri $url -OutFile $installer -TimeoutSec 120
            if ((Get-FileHash -LiteralPath $installer -Algorithm SHA256).Hash -ne $expected.Groups['hash'].Value) {
                throw 'Rustup 安装程序 SHA-256 校验失败。'
            }
            Invoke-Checked $installer @('-y', '--no-modify-path', '--default-host', $target, '--default-toolchain', 'none')
            $rustup = Resolve-RustTool 'rustup.exe'
            $cargo = Resolve-RustTool 'cargo.exe'
        }
        $toolchains = Invoke-Checked $rustup @('toolchain', 'list')
        if (-not ($toolchains | Where-Object { ($_ -split '\s+', 2)[0] -eq $toolchain })) {
            Invoke-Checked $rustup @('toolchain', 'install', $toolchain, '--profile', 'minimal', '--component', 'clippy', '--component', 'rustfmt')
        } else {
            $components = Invoke-Checked $rustup @('component', 'list', '--installed', '--toolchain', $toolchain)
            $missing = @('clippy', 'rustfmt') | Where-Object { "$_-$target" -notin $components }
            if ($missing) {
                Invoke-Checked $rustup (@('component', 'add', '--toolchain', $toolchain) + $missing)
            }
        }
        Invoke-Checked $cargo @("+$toolchain", '--version')
        return
    }

    if (-not $cargo -or -not (Test-Path -LiteralPath $cargo -PathType Leaf)) {
        throw '请先执行 tools/dev.ps1 -Action Bootstrap。'
    }

    if ($Action -eq 'Quick') {
        Invoke-Checked $cargo @("+$toolchain", 'fmt', '--all', '--check')
        if (-not [string]::IsNullOrWhiteSpace($Package)) {
            Invoke-Checked $cargo @("+$toolchain", 'clippy', '-p', $Package, '--all-targets', '--locked', '--', '-D', 'warnings')
            Invoke-Checked $cargo @("+$toolchain", 'test', '-p', $Package, '--locked')
            if ($SyncVscode -and $env:GITHUB_ACTIONS -ne 'true' -and $Package -in @('af-runtime', 'af-host', 'af-settings', 'af-cli')) {
                & "$PSScriptRoot/vscode.ps1" -Target $Package -AllowRunning
                if ($LASTEXITCODE -ne 0) { throw "同步 $Package 调试产物失败（退出码 $LASTEXITCODE）。" }
            }
        } else {
            Invoke-Checked $cargo @("+$toolchain", 'clippy', '--workspace', '--all-targets', '--locked', '--', '-D', 'warnings')
            Invoke-Checked $cargo @("+$toolchain", 'test', '--workspace', '--locked')
            if ($SyncVscode -and $env:GITHUB_ACTIONS -ne 'true') {
                & "$PSScriptRoot/vscode.ps1" -Target Debug -AllowRunning
                if ($LASTEXITCODE -ne 0) { throw "同步调试产物失败（退出码 $LASTEXITCODE）。" }
            }
        }
        return
    }

    Test-DocLinks -Root $repoRoot
    Invoke-Checked $cargo @("+$toolchain", 'fmt', '--all', '--check')
    Invoke-Checked $cargo @("+$toolchain", 'clippy', '--workspace', '--all-targets', '--locked', '--', '-D', 'warnings')
    Invoke-Checked $cargo @("+$toolchain", 'test', '--workspace', '--locked')
    Invoke-Checked $cargo @("+$toolchain", 'test', '-p', 'af-host', '--locked', 'native::memory_stability_tests::track_switch_50x_memory_stability', '--', '--ignored', '--exact', '--nocapture')
    $report = Invoke-Checked $cargo @("+$toolchain", 'run', '--quiet', '--locked', '-p', 'af-cli', '--', 'verify', '--suite', 'smoke', '--json')
    $reportDir = Join-Path $repoRoot 'artifacts\ci'
    New-Item -ItemType Directory -Force -Path $reportDir | Out-Null
    Set-Content -LiteralPath (Join-Path $reportDir 'cli-smoke.json') -Value $report -Encoding utf8
    $parity = & $cargo "+$toolchain" run --quiet --locked -p af-cli -- verify --suite parity --json
    $parityExit = $LASTEXITCODE
    if ($parity) {
        Set-Content -LiteralPath (Join-Path $reportDir 'parity.json') -Value $parity -Encoding utf8
        foreach ($case in ($parity | ConvertFrom-Json -Depth 100).cases) {
            if ($null -ne $case.report) {
                $case.report | ConvertTo-Json -Compress -Depth 100 |
                    Set-Content -LiteralPath (Join-Path $reportDir $case.artifact) -Encoding utf8
            }
        }
    }
    if ($parityExit -ne 0) {
        throw "离线 parity 套件退出码为 $parityExit。"
    }
    if (-not $parity) {
        throw '离线 parity 套件未生成报告。'
    }

    if ($Action -eq 'Check') {
        if ($SyncVscode -and $env:GITHUB_ACTIONS -ne 'true') {
            & "$PSScriptRoot/vscode.ps1" -Target Debug -AllowRunning
            if ($LASTEXITCODE -ne 0) { throw "同步调试产物失败（退出码 $LASTEXITCODE）。" }
        }
        return
    }

    $quickLaunchTarget = $env:AFD_QUICK_LAUNCH_QA_TARGET
    try {
        if (-not $quickLaunchTarget) {
            $rustc = $afdRustc
            if (-not $rustc -or -not (Test-Path -LiteralPath $rustc -PathType Leaf)) {
                throw '找不到 rustc.exe，请先执行 tools/dev.ps1 -Action Bootstrap。'
            }
            $fixture = Join-Path $reportDir 'af-quick-launch-qa.exe'
            '#![windows_subsystem = "windows"] fn main() {}' |
                & $rustc "+$toolchain" --target $target -C linker=rust-lld -o $fixture -
            if ($LASTEXITCODE -ne 0) {
                throw "无法生成快捷启动夹具（退出码 $LASTEXITCODE）。"
            }
            $env:AFD_QUICK_LAUNCH_QA_TARGET = $fixture
        }
        Invoke-Checked $cargo @("+$toolchain", 'test', '--workspace', '--locked', '--', '--ignored', '--skip', 'native::memory_stability_tests::track_switch_50x_memory_stability')
    } finally {
        $env:AFD_QUICK_LAUNCH_QA_TARGET = $quickLaunchTarget
    }
    Invoke-Checked $cargo @("+$toolchain", 'build', '--workspace', '--release', '--locked', '--target', $target)
} finally {
    Pop-Location
}
