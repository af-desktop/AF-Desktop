#requires -Version 7.0
# 构建并封装 AF-Desktop Windows x64 免安装便携包（ZIP + SHA256SUMS.txt）。

[CmdletBinding()]
param(
    [ValidateSet('dist', 'release')]
    [string] $Profile = 'dist',
    [switch] $SkipBuild,
    [string] $OutputDir = '',
    [string] $ExpectedVersion = ''
)

$ErrorActionPreference = 'Stop'
. "$PSScriptRoot/rust-env.ps1"

$target = 'x86_64-pc-windows-msvc'
$toolchainPath = Join-Path $repoRoot 'rust-toolchain.toml'
$pin = [regex]::Match(
    (Get-Content -LiteralPath $toolchainPath -Raw -Encoding utf8),
    '(?m)^channel = "(?<version>\d+\.\d+\.\d+)"\r?$'
)
if (-not $pin.Success) {
    throw 'rust-toolchain.toml 必须固定到具体 Rust 版本。'
}
$toolchain = "$($pin.Groups['version'].Value)-$target"

# 校验全部核心应用包版本完全一致，并按需与 CI Tag 期望版本对齐。
$appPackages = @('af-desktop', 'af-host', 'af-runtime', 'af-settings', 'af-cli')
$packageVersions = [ordered]@{}
foreach ($pkg in $appPackages) {
    $manifestPath = Join-Path $repoRoot "apps\$pkg\Cargo.toml"
    if (-not (Test-Path -LiteralPath $manifestPath -PathType Leaf)) {
        throw "找不到应用包清单：$manifestPath"
    }
    $manifestRaw = Get-Content -LiteralPath $manifestPath -Raw -Encoding utf8
    $verMatch = [regex]::Match(
        $manifestRaw,
        '(?ms)^\[package\]\r?\n(?:(?!^\[).)*?^version\s*=\s*"(?<version>[^"]+)"\r?$'
    )
    if (-not $verMatch.Success) {
        throw "无法从 $manifestPath 的 [package] 段解析 version。"
    }
    $packageVersions[$pkg] = $verMatch.Groups['version'].Value.Trim()
}

$uniqueVersions = @($packageVersions.Values | Select-Object -Unique)
if ($uniqueVersions.Count -ne 1) {
    $summary = ($packageVersions.GetEnumerator() | ForEach-Object { "$($_.Key)=$($_.Value)" }) -join ', '
    throw "核心应用包的 version 不一致：$summary"
}
$version = $uniqueVersions[0]

if (-not [string]::IsNullOrWhiteSpace($ExpectedVersion)) {
    $normalizedExpected = $ExpectedVersion.Trim()
    if ($version -ne $normalizedExpected) {
        throw "Cargo.toml 应用版本 ($version) 与期望版本 ($normalizedExpected) 不一致。"
    }
}

# 按锁定工具链与目标三元组仅构建统一单可执行文件包 af-desktop（输出 AF-Desktop.exe）。
if (-not $SkipBuild) {
    if (-not $afdCargo -or -not (Test-Path -LiteralPath $afdCargo -PathType Leaf)) {
        throw '找不到 cargo.exe，请先执行 tools/dev.ps1 -Action Bootstrap。'
    }
    $profileArgs = if ($Profile -eq 'release') {
        @('--release')
    } else {
        @('--profile', $Profile)
    }
    $cargoArgs = @(
        "+$toolchain",
        'build',
        '--locked'
    ) + $profileArgs + @(
        '--target', $target,
        '-p', 'af-desktop'
    )

    Push-Location -LiteralPath $repoRoot
    try {
        Write-Host "正在构建统一便携包二进制 af-desktop (version=$version, profile=$Profile, target=$target)..."
        & $afdCargo @cargoArgs
        if ($LASTEXITCODE -ne 0) {
            throw "cargo build 失败，退出码为 $LASTEXITCODE。"
        }
    } finally {
        Pop-Location
    }
}

# 探测构建产物目录（兼容 CARGO_TARGET_DIR 与默认 target 目录）。
$targetRoot = [IO.Path]::GetFullPath($afdTargetDir)
$binDir = Join-Path $targetRoot "$target\$Profile"
if (-not (Test-Path -LiteralPath $binDir -PathType Container)) {
    throw "找不到构建产物目录：$binDir（若传入了 -SkipBuild，请先完成 $Profile 构建）。"
}

$resolvedOutputDir = if ([string]::IsNullOrWhiteSpace($OutputDir)) {
    Join-Path $repoRoot 'artifacts\release'
} else {
    [IO.Path]::GetFullPath($OutputDir)
}

$exeName = 'AF-Desktop.exe'
$exeSrc = Join-Path $binDir $exeName
$licenseSrc = Join-Path $repoRoot 'LICENSE'

# 强制校验便携包必需输入齐全（图标资源与 LICENSE/THIRD-PARTY-NOTICES.md 已编译内嵌于 AF-Desktop.exe）。
$missingInputs = [System.Collections.Generic.List[string]]::new()
foreach ($p in @($exeSrc, $licenseSrc)) {
    if (-not (Test-Path -LiteralPath $p -PathType Leaf)) {
        $missingInputs.Add($p)
    }
}
if ($missingInputs.Count -gt 0) {
    $detail = ($missingInputs | ForEach-Object { "  - $_" }) -join [Environment]::NewLine
    throw "打包前缺少必需产物或文件（共 $($missingInputs.Count) 项）：`n$detail"
}

$packageName = "AF-Desktop-v$version-win64-portable"
$stagingRoot = Join-Path $resolvedOutputDir 'staging'
$bundleDir = Join-Path $stagingRoot $packageName
$zipName = "$packageName.zip"
$zipPath = Join-Path $resolvedOutputDir $zipName
$shaPath = Join-Path $resolvedOutputDir 'SHA256SUMS.txt'

New-Item -ItemType Directory -Force -Path $resolvedOutputDir | Out-Null
if (Test-Path -LiteralPath $stagingRoot) {
    Remove-Item -LiteralPath $stagingRoot -Recurse -Force
}
if (Test-Path -LiteralPath $zipPath) {
    Remove-Item -LiteralPath $zipPath -Force
}

$exeBytes = 0L
try {
    New-Item -ItemType Directory -Force -Path $bundleDir | Out-Null

    $exeDst = Join-Path $bundleDir $exeName
    Copy-Item -LiteralPath $exeSrc -Destination $exeDst -Force
    $exeBytes = (Get-Item -LiteralPath $exeDst).Length

    Copy-Item -LiteralPath $licenseSrc -Destination (Join-Path $bundleDir 'LICENSE') -Force

    # 严格白名单与防污染校验：零子目录，仅允许 AF-Desktop.exe 与 LICENSE 两个文件。
    $expectedRelPaths = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::OrdinalIgnoreCase)
    [void]$expectedRelPaths.Add('AF-Desktop.exe')
    [void]$expectedRelPaths.Add('LICENSE')

    $stagedItems = @(Get-ChildItem -LiteralPath $bundleDir -Recurse -Force)
    foreach ($item in $stagedItems) {
        $rel = [IO.Path]::GetRelativePath($bundleDir, $item.FullName)
        if ($item.PSIsContainer) {
            throw "staging 目录严禁包含任何子目录：$rel"
        }
        if (
            $item.Extension -in @('.pdb', '.tmp', '.log', '.bak') -or
            $item.Name -ieq 'settings.json' -or
            $item.Name -ilike 'README*' -or
            $item.Name -ilike 'CHANGELOG*' -or
            $item.Name -ieq 'assets' -or
            ($item.Extension -ieq '.exe' -and $item.Name -ine 'AF-Desktop.exe') -or
            -not $expectedRelPaths.Contains($rel)
        ) {
            throw "staging 目录包含禁止或非预期文件：$rel"
        }
    }
    if ($stagedItems.Count -ne $expectedRelPaths.Count) {
        throw "staging 目录文件数量不匹配：实际 $($stagedItems.Count)，期望 $($expectedRelPaths.Count)（仅允许 AF-Desktop.exe 与 LICENSE）。"
    }

    Compress-Archive -LiteralPath $bundleDir -DestinationPath $zipPath -CompressionLevel Optimal

    $sha256 = (Get-FileHash -LiteralPath $zipPath -Algorithm SHA256).Hash.ToLowerInvariant()
    $shaContent = "$sha256  $zipName`n"
    [System.IO.File]::WriteAllBytes(
        $shaPath,
        [System.Text.UTF8Encoding]::new($false).GetBytes($shaContent)
    )
} finally {
    # 始终清理 staging 临时目录，仅保留最终便携包与校验和文件。
    if (Test-Path -LiteralPath $stagingRoot) {
        Remove-Item -LiteralPath $stagingRoot -Recurse -Force
    }
}

$zipBytes = (Get-Item -LiteralPath $zipPath).Length
$mib = 1024.0 * 1024.0

Write-Host ''
Write-Host "=== AF-Desktop Portable Bundle ($packageName, profile=$Profile) ==="
Write-Host ("  {0,-18} {1,12:N0} bytes ({2,6:F2} MiB)" -f $exeName, $exeBytes, ($exeBytes / $mib))
Write-Host ("  {0,-18} {1,12:N0} bytes ({2,6:F2} MiB)" -f $zipName, $zipBytes, ($zipBytes / $mib))
Write-Host "  SHA-256:           $sha256"
Write-Host "  Output ZIP:        $zipPath"
Write-Host "  Checksums:         $shaPath"
