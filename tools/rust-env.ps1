#requires -Version 7.0
# 在当前 PowerShell 进程只读探测可用的 VS 2022/2026、Windows 11 SDK 与 Rust 工具链。
# 不注入 VsDevShell 或链接器环境变量，确保脚本与裸 cargo/rust-analyzer 共享同一构建指纹。

if (-not $IsWindows) {
    throw 'AF-Desktop 当前使用 Windows x64 MSVC 工具链。'
}

$minSdkVersion = [version]'10.0.22000.0'
$preferredSdkVersion = '10.0.28000.0'
$repoRoot = Split-Path -Parent $PSScriptRoot

$vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
if (-not (Test-Path -LiteralPath $vswhere -PathType Leaf)) {
    throw '请安装 Visual Studio 2022/2026 Build Tools 与 MSVC x64 组件。'
}
$vsInstall = & $vswhere -latest -products '*' -version '[17.0,)' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
if ($LASTEXITCODE -ne 0 -or -not $vsInstall) {
    throw '找不到已安装 MSVC x64 组件的 Visual Studio 2022/2026。'
}

function Get-BestWindowsSdkVersion([version] $MinVersion, [string] $Preferred) {
    $kitsKey = 'HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows Kits\Installed Roots'
    $kitsRoot = (Get-ItemProperty -LiteralPath $kitsKey -Name KitsRoot10 -ErrorAction SilentlyContinue).KitsRoot10
    if (-not $kitsRoot) {
        return $null
    }
    $libRoot = Join-Path $kitsRoot 'Lib'
    if (-not (Test-Path -LiteralPath $libRoot -PathType Container)) {
        return $null
    }
    $candidates = Get-ChildItem -LiteralPath $libRoot -Directory -ErrorAction SilentlyContinue |
        Where-Object {
            $parsed = $null
            [version]::TryParse($_.Name, [ref]$parsed) -and
            $parsed -ge $MinVersion -and
            (Test-Path -LiteralPath (Join-Path $_.FullName 'um\x64\kernel32.lib') -PathType Leaf)
        } |
        Sort-Object { [version]$_.Name } -Descending
    if (-not $candidates) {
        return $null
    }
    $preferredMatch = $candidates | Where-Object { $_.Name -eq $Preferred } | Select-Object -First 1
    if ($preferredMatch) {
        return $preferredMatch.Name
    }
    return ($candidates | Select-Object -First 1).Name
}

$msvcToolsRoot = Join-Path $vsInstall 'VC\Tools\MSVC'
$msvcDir = if (Test-Path -LiteralPath $msvcToolsRoot -PathType Container) {
    Get-ChildItem -LiteralPath $msvcToolsRoot -Directory -ErrorAction SilentlyContinue |
        Where-Object { Test-Path -LiteralPath (Join-Path $_.FullName 'bin\Hostx64\x64\link.exe') -PathType Leaf } |
        Select-Object -First 1
} else {
    $null
}
if (-not $msvcDir) {
    throw '找不到 MSVC x64 工具链目录，请检查 Visual Studio C++ 组件。'
}

$selectedSdk = Get-BestWindowsSdkVersion -MinVersion $minSdkVersion -Preferred $preferredSdkVersion
if (-not $selectedSdk) {
    throw "需要 Windows 11 SDK (>= $minSdkVersion)。请安装 Windows 11 SDK 桌面 C++ x64 组件。"
}

# 优先尊重显式环境变量或 CI 临时目录；普通本地开发不改写 CARGO_HOME/RUSTUP_HOME/CARGO_TARGET_DIR。
$explicitDevRoot = if (-not [string]::IsNullOrWhiteSpace($env:AFD_RUST_DEV_ROOT)) {
    $env:AFD_RUST_DEV_ROOT
} elseif (-not [string]::IsNullOrWhiteSpace($env:AFMB_RUST_DEV_ROOT)) {
    $env:AFMB_RUST_DEV_ROOT
} else {
    $null
}

if ($explicitDevRoot) {
    $devRoot = [IO.Path]::GetFullPath($explicitDevRoot)
    $env:RUSTUP_HOME = Join-Path $devRoot 'rustup'
    $env:CARGO_HOME = Join-Path $devRoot 'cargo'
    if ([string]::IsNullOrWhiteSpace($env:CARGO_TARGET_DIR)) {
        $env:CARGO_TARGET_DIR = Join-Path $devRoot 'targets\AF-Desktop'
    }
    $cargoBin = Join-Path $env:CARGO_HOME 'bin'
    if ($cargoBin -notin ($env:Path -split ';')) {
        $env:Path = "$cargoBin;$env:Path"
    }
} elseif ($env:GITHUB_ACTIONS -eq 'true' -and $env:RUNNER_TEMP) {
    $devRoot = [IO.Path]::GetFullPath((Join-Path $env:RUNNER_TEMP 'afd-rust-dev'))
    $env:RUSTUP_HOME = Join-Path $devRoot 'rustup'
    $env:CARGO_HOME = Join-Path $devRoot 'cargo'
    if ([string]::IsNullOrWhiteSpace($env:CARGO_TARGET_DIR)) {
        $env:CARGO_TARGET_DIR = Join-Path $devRoot 'targets\AF-Desktop'
    }
    $cargoBin = Join-Path $env:CARGO_HOME 'bin'
    if ($cargoBin -notin ($env:Path -split ';')) {
        $env:Path = "$cargoBin;$env:Path"
    }
} else {
    $devRoot = [IO.Path]::GetFullPath((Join-Path $env:LOCALAPPDATA 'AF-Desktop-dev'))
}

function Resolve-RustTool([string] $Name) {
    if (-not [string]::IsNullOrWhiteSpace($env:CARGO_HOME)) {
        $fromHome = Join-Path $env:CARGO_HOME "bin\$Name"
        if (Test-Path -LiteralPath $fromHome -PathType Leaf) {
            return $fromHome
        }
    }
    $cmd = Get-Command $Name -ErrorAction SilentlyContinue
    if ($cmd) {
        return $cmd.Source
    }
    $fallback = Join-Path $env:USERPROFILE ".cargo\bin\$Name"
    if (Test-Path -LiteralPath $fallback -PathType Leaf) {
        return $fallback
    }
    return $null
}

$afdCargo = Resolve-RustTool 'cargo.exe'
$afdRustup = Resolve-RustTool 'rustup.exe'
$afdRustc = Resolve-RustTool 'rustc.exe'
$afdTargetDir = if (-not [string]::IsNullOrWhiteSpace($env:CARGO_TARGET_DIR)) {
    $env:CARGO_TARGET_DIR
} else {
    Join-Path $repoRoot 'target'
}
