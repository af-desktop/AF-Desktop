#requires -Version 7.0
<#
.SYNOPSIS
    AF-Desktop 极轻一键开发启动与验收台（适配统一单可执行文件 AF-Desktop.exe）。
    通过 $PSScriptRoot 定位仓根并直接复用 tools/rust-env.ps1 的 $afdCargo 与 $afdTargetDir；
    离屏验收图统一写入 artifacts/launcher/（已在 .gitignore 忽略）。
#>

[CmdletBinding()]
param(
    [ValidateSet('Release', 'Debug')]
    [string] $Mode = 'Release'
)

$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)
try { $Host.UI.RawUI.WindowTitle = 'AF-Desktop 开发启动台' } catch {}

$repoRoot = Split-Path -Parent $PSScriptRoot
$launcherRoot = Join-Path $repoRoot 'artifacts\launcher'
$userDataRoot = Join-Path $env:LOCALAPPDATA 'AF-Desktop'
$exportDir = Join-Path $launcherRoot 'export'

$script:RustEnvLoaded = $false
$script:AfdCargo = $null
$script:AfdTargetDir = $null

function Ensure-RustEnv {
    if ($script:RustEnvLoaded) {
        return
    }
    Write-Host '正在加载 tools/rust-env.ps1（MSVC + Rust 锁定工具链）...' -ForegroundColor DarkCyan
    . (Join-Path $PSScriptRoot 'rust-env.ps1')
    $script:AfdCargo = $afdCargo
    $script:AfdTargetDir = $afdTargetDir
    $script:RustEnvLoaded = $true
}

function Resolve-TargetRoot {
    if ($script:AfdTargetDir) {
        return $script:AfdTargetDir
    }
    try {
        Ensure-RustEnv
        if ($script:AfdTargetDir) {
            return $script:AfdTargetDir
        }
    } catch {
        # 允许在未安装构建工具的环境中查看运行状态；真正编译时会再次抛出明细错误
    }
    if (-not [string]::IsNullOrWhiteSpace($env:CARGO_TARGET_DIR)) {
        return $env:CARGO_TARGET_DIR
    }
    return (Join-Path $repoRoot 'target')
}

function Get-BinDir([string] $BuildMode) {
    $targetRoot = Resolve-TargetRoot
    $sub = if ($BuildMode -eq 'Release') { 'release' } else { 'debug' }
    $primary = Join-Path $targetRoot $sub
    if (Test-Path -LiteralPath $primary) {
        return $primary
    }
    if ($BuildMode -eq 'Debug') {
        $fallback = Join-Path $repoRoot 'artifacts\debug'
        if (Test-Path -LiteralPath $fallback) {
            return $fallback
        }
    }
    return $primary
}

function Get-LockedToolchain {
    $pin = [regex]::Match(
        (Get-Content -LiteralPath (Join-Path $repoRoot 'rust-toolchain.toml') -Raw),
        '(?m)^channel = "(?<version>\d+\.\d+\.\d+)"\r?$'
    )
    if (-not $pin.Success) {
        throw '无法从 rust-toolchain.toml 解析锁定 Rust 版本。'
    }
    return "$($pin.Groups['version'].Value)-x86_64-pc-windows-msvc"
}

function Build-Packages([string] $BuildMode, [string[]] $Packages) {
    Ensure-RustEnv
    $toolchain = Get-LockedToolchain
    $cargo = $script:AfdCargo
    if (-not $cargo -or -not (Test-Path -LiteralPath $cargo -PathType Leaf)) {
        throw '找不到 cargo.exe，请先运行 tools/dev.ps1 -Action Bootstrap 或将 Rust 加入 PATH。'
    }
    $argsList = [System.Collections.Generic.List[string]]::new()
    $argsList.Add("+$toolchain")
    $argsList.Add('build')
    $argsList.Add('--locked')
    $argsList.Add('--manifest-path')
    $argsList.Add((Join-Path $repoRoot 'Cargo.toml'))
    if ($BuildMode -eq 'Release') {
        $argsList.Add('--release')
    }
    foreach ($pkg in $Packages) {
        $argsList.Add('-p')
        $argsList.Add($pkg)
    }

    Write-Host ("`n> cargo " + ($argsList -join ' ')) -ForegroundColor DarkGray
    & $cargo @argsList
    if ($LASTEXITCODE -ne 0) {
        throw "编译失败（退出码 $LASTEXITCODE）。"
    }
    Write-Host "编译完成 ($BuildMode): $($Packages -join ', ')" -ForegroundColor Green
}

function Stop-AllAfdProcesses {
    $binDir = Get-BinDir -BuildMode $script:Mode
    $desktopExe = Join-Path $binDir 'AF-Desktop.exe'
    $cliExe = Join-Path $binDir 'af-cli.exe'
    $hasRuntime = Get-Process -Name 'AF-Desktop', 'af-runtime' -ErrorAction SilentlyContinue
    if ($hasRuntime) {
        try {
            if (Test-Path -LiteralPath $desktopExe -PathType Leaf) {
                & $desktopExe --cli app stop --live --json 2>&1 | Out-Null
                Start-Sleep -Milliseconds 350
            } elseif (Test-Path -LiteralPath $cliExe -PathType Leaf) {
                & $cliExe app stop --live --json *> $null
                Start-Sleep -Milliseconds 350
            }
        } catch {
            # 忽略优雅退出失败，由后续强杀兜底
        }
    }

    $targets = Get-Process -Name 'AF-Desktop', 'af-host', 'af-settings', 'af-runtime' -ErrorAction SilentlyContinue
    if ($targets) {
        $targets | Stop-Process -Force -ErrorAction SilentlyContinue
        Start-Sleep -Milliseconds 300
        Write-Host "已停止 $($targets.Count) 个 AFD 进程。" -ForegroundColor Yellow
    } else {
        Write-Host '当前没有运行中的 AFD 进程。' -ForegroundColor DarkGray
    }
}

function Wait-RuntimeReady([string] $BinDir) {
    $desktopExe = Join-Path $BinDir 'AF-Desktop.exe'
    $cliExe = Join-Path $BinDir 'af-cli.exe'
    $useDesktop = Test-Path -LiteralPath $desktopExe -PathType Leaf
    $useCli = (-not $useDesktop) -and (Test-Path -LiteralPath $cliExe -PathType Leaf)
    if (-not $useDesktop -and -not $useCli) {
        Start-Sleep -Milliseconds 700
        return
    }
    for ($i = 0; $i -lt 15; $i++) {
        try {
            if ($useDesktop) {
                & $desktopExe --cli app status --live --json 2>&1 | Out-Null
            } else {
                & $cliExe app status --live --json *> $null
            }
            if ($LASTEXITCODE -eq 0) {
                return
            }
        } catch {
        }
        Start-Sleep -Milliseconds 200
    }
}

function Get-StaleDesktopReason([string] $BinDir, [string] $DesktopExe) {
    $desktopTime = (Get-Item -LiteralPath $DesktopExe).LastWriteTimeUtc
    $reasons = [System.Collections.Generic.List[string]]::new()

    $hostExe = Join-Path $BinDir 'af-host.exe'
    if (Test-Path -LiteralPath $hostExe -PathType Leaf) {
        $hostTime = (Get-Item -LiteralPath $hostExe).LastWriteTimeUtc
        if ($desktopTime -lt $hostTime) {
            $reasons.Add("早于同目录 af-host.exe（$($hostTime.ToLocalTime().ToString('HH:mm:ss'))）")
        }
    }

    try {
        $gitEpochRaw = (& git -C $repoRoot log -1 --format=%ct 2>$null)
        if ($LASTEXITCODE -eq 0 -and -not [string]::IsNullOrWhiteSpace($gitEpochRaw)) {
            $commitTime = [DateTimeOffset]::FromUnixTimeSeconds([long]$gitEpochRaw.Trim()).UtcDateTime
            if ($desktopTime -lt $commitTime) {
                $shortHash = (& git -C $repoRoot rev-parse --short HEAD 2>$null)
                $tag = if ($LASTEXITCODE -eq 0 -and $shortHash) { $shortHash.Trim() } else { 'HEAD' }
                $reasons.Add("早于最新提交 $tag（$($commitTime.ToLocalTime().ToString('yyyy-MM-dd HH:mm:ss'))）")
            }
        }
    } catch {
        # git 不可用时跳过提交时间对比
    }

    if ($reasons.Count -gt 0) {
        return ($reasons -join '，且')
    }
    return $null
}

function Start-Suite([string] $BuildMode, [switch] $SkipStaleCheck) {
    $binDir = Get-BinDir -BuildMode $BuildMode
    $desktopExe = Join-Path $binDir 'AF-Desktop.exe'

    if (-not (Test-Path -LiteralPath $desktopExe -PathType Leaf)) {
        Write-Host "当前 $BuildMode 目录缺少 AF-Desktop.exe，正在自动编译 af-desktop..." -ForegroundColor Cyan
        Build-Packages -BuildMode $BuildMode -Packages @('af-desktop')
        $binDir = Get-BinDir -BuildMode $BuildMode
        $desktopExe = Join-Path $binDir 'AF-Desktop.exe'
    } elseif (-not $SkipStaleCheck) {
        $staleReason = Get-StaleDesktopReason -BinDir $binDir -DesktopExe $desktopExe
        if ($staleReason) {
            Write-Host "检测到当前 $BuildMode 版 AF-Desktop.exe 可能为旧包：$staleReason。" -ForegroundColor Yellow
            $ans = Read-Host '是否先增量编译 af-desktop 再启动？[Y/n]（默认 Y）'
            if ([string]::IsNullOrWhiteSpace($ans) -or $ans.Trim() -match '^[Yy]$') {
                Stop-AllAfdProcesses
                Build-Packages -BuildMode $BuildMode -Packages @('af-desktop')
                $binDir = Get-BinDir -BuildMode $BuildMode
                $desktopExe = Join-Path $binDir 'AF-Desktop.exe'
            }
        }
    }

    Stop-AllAfdProcesses

    $prevLog = $env:RUST_LOG
    try {
        $env:RUST_LOG = if ($BuildMode -eq 'Debug') {
            'info,af_desktop=debug,af_runtime=debug,af_host=debug,af_client=debug'
        } else {
            'info'
        }

        Write-Host "启动单进程 AF-Desktop.exe ($BuildMode)..." -ForegroundColor Cyan
        Start-Process -FilePath $desktopExe -WorkingDirectory $repoRoot
        Wait-RuntimeReady -BinDir $binDir
    } finally {
        if ($null -eq $prevLog) { Remove-Item Env:RUST_LOG -ErrorAction SilentlyContinue }
        else { $env:RUST_LOG = $prevLog }
    }

    Start-Sleep -Milliseconds 400
    $running = @(Get-Process -Name 'AF-Desktop' -ErrorAction SilentlyContinue)
    if ($running.Count -gt 0) {
        Write-Host "AF-Desktop.exe 已启动（PID=$($running[0].Id)，单进程内嵌后端；按 4 可全部停止）！" -ForegroundColor Green
    } else {
        Write-Host '未检测到 AF-Desktop 进程，请按 7 查看最新日志排查。' -ForegroundColor Yellow
    }
}

function Start-SettingsWindow([string] $BuildMode) {
    $binDir = Get-BinDir -BuildMode $BuildMode
    $desktopExe = Join-Path $binDir 'AF-Desktop.exe'
    $needsBuild = -not (Test-Path -LiteralPath $desktopExe -PathType Leaf)

    if ($needsBuild) {
        Write-Host "$BuildMode 档位尚未编译 AF-Desktop.exe。" -ForegroundColor Yellow
        $ans = Read-Host "输入 Y 立刻编译 $BuildMode 版，输入 D 直接启动 Debug 版，回车取消"
        if ($ans -match '^[Yy]$') {
            Build-Packages -BuildMode $BuildMode -Packages @('af-desktop')
            $desktopExe = Join-Path (Get-BinDir -BuildMode $BuildMode) 'AF-Desktop.exe'
        } elseif ($ans -match '^[Dd]$') {
            $desktopExe = Join-Path (Get-BinDir -BuildMode 'Debug') 'AF-Desktop.exe'
            if (-not (Test-Path -LiteralPath $desktopExe -PathType Leaf)) {
                Write-Host 'Debug 档位也没有 AF-Desktop.exe，请先按 5 编译。' -ForegroundColor Red
                return
            }
        } else {
            return
        }
    }

    if (-not (Get-Process -Name 'AF-Desktop', 'af-runtime' -ErrorAction SilentlyContinue)) {
        Write-Host '提示：AF-Desktop 尚未启动，设置窗口需要后端运行。建议先按 1 启动单进程宿主。' -ForegroundColor Yellow
    }

    Start-Process -FilePath $desktopExe -ArgumentList @('--settings') -WorkingDirectory $repoRoot
    Write-Host "已拉起设置窗口：$desktopExe --settings" -ForegroundColor Green
}

function Start-DesktopCardDemo([string] $BuildMode) {
    $binDir = Get-BinDir -BuildMode $BuildMode
    $desktopExe = Join-Path $binDir 'AF-Desktop.exe'
    if (-not (Test-Path -LiteralPath $desktopExe -PathType Leaf)) {
        Build-Packages -BuildMode $BuildMode -Packages @('af-desktop')
        $desktopExe = Join-Path (Get-BinDir -BuildMode $BuildMode) 'AF-Desktop.exe'
    }
    Start-Process -FilePath $desktopExe -ArgumentList @('--desktop-card-demo') -WorkingDirectory $repoRoot
    Write-Host "已拉起桌面媒体卡独立演示 ($BuildMode)。" -ForegroundColor Green
}

function Export-OffscreenShots([string] $BuildMode) {
    $binDir = Get-BinDir -BuildMode $BuildMode
    $desktopExe = Join-Path $binDir 'AF-Desktop.exe'
    if (-not (Test-Path -LiteralPath $desktopExe -PathType Leaf)) {
        Build-Packages -BuildMode $BuildMode -Packages @('af-desktop')
        $desktopExe = Join-Path (Get-BinDir -BuildMode $BuildMode) 'AF-Desktop.exe'
    }

    $accDir = Join-Path $exportDir 'acceptance-4sheet'
    New-Item -ItemType Directory -Force -Path $accDir | Out-Null

    Write-Host '正在导出 4 图正交对比验收拼图 + 布局 JSON 并运行防假开关像素门禁...' -ForegroundColor Cyan
    & $desktopExe --acceptance-export $accDir --verify 2>&1 | Out-Host
    if ($LASTEXITCODE -ne 0) {
        throw "离屏验收或像素门禁未通过（退出码 $LASTEXITCODE）。"
    }
    Write-Host "导出与门禁通过：$accDir" -ForegroundColor Green
    Start-Process explorer.exe $accDir
}

function Get-LatestLogFile {
    $candidates = @(
        (Join-Path $userDataRoot 'logs'),
        (Join-Path $launcherRoot 'runtime-settings\logs'),
        (Join-Path $env:APPDATA 'AF-Desktop\logs')
    )
    foreach ($dir in $candidates) {
        if (Test-Path -LiteralPath $dir -PathType Container) {
            $latest = Get-ChildItem -LiteralPath $dir -File -ErrorAction SilentlyContinue |
                Sort-Object LastWriteTime -Descending |
                Select-Object -First 1
            if ($latest) { return $latest }
        }
    }
    return $null
}

function Watch-LatestLog {
    $log = Get-LatestLogFile
    if (-not $log) {
        Write-Host "未找到日志文件（检查目录：$userDataRoot\logs）。" -ForegroundColor Yellow
        return
    }
    Write-Host "正在实时追踪日志：$($log.FullName)" -ForegroundColor Cyan
    Write-Host '（按 Ctrl+C 停止追踪并返回菜单）' -ForegroundColor DarkGray
    try {
        Get-Content -LiteralPath $log.FullName -Tail 35 -Wait -Encoding utf8
    } catch [System.Management.Automation.PipelineStoppedException] {
        # Ctrl+C 正常中断返回菜单
    }
}

function Get-ProcessMemoryMetrics([System.Diagnostics.Process] $Proc) {
    $commitMb = [Math]::Round($Proc.PrivateMemorySize64 / 1MB, 1)
    if (-not $script:WinMemChecked) {
        $script:WinMemChecked = $true
        $script:WinMemReady = $false
        try {
            if (-not ('AfdLauncherWinMem' -as [type])) {
                Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class AfdLauncherWinMem {
    [StructLayout(LayoutKind.Sequential)]
    public struct PROCESS_MEMORY_COUNTERS_EX2 {
        public uint cb;
        public uint PageFaultCount;
        public UIntPtr PeakWorkingSetSize;
        public UIntPtr WorkingSetSize;
        public UIntPtr QuotaPeakPagedPoolUsage;
        public UIntPtr QuotaPagedPoolUsage;
        public UIntPtr QuotaPeakNonPagedPoolUsage;
        public UIntPtr QuotaNonPagedPoolUsage;
        public UIntPtr PagefileUsage;
        public UIntPtr PeakPagefileUsage;
        public UIntPtr PrivateUsage;
        public UIntPtr PrivateWorkingSetSize;
        public ulong SharedCommitUsage;
    }
    [DllImport("kernel32.dll", SetLastError = true)]
    public static extern bool K32GetProcessMemoryInfo(
        IntPtr hProcess,
        out PROCESS_MEMORY_COUNTERS_EX2 ppsmemCounters,
        uint cb
    );
}
'@
            }
            $script:WinMemReady = $true
        } catch {
            $script:WinMemReady = $false
        }
    }

    if ($script:WinMemReady) {
        try {
            $counters = New-Object AfdLauncherWinMem+PROCESS_MEMORY_COUNTERS_EX2
            $counters.cb = [uint32][System.Runtime.InteropServices.Marshal]::SizeOf($counters)
            if ([AfdLauncherWinMem]::K32GetProcessMemoryInfo($Proc.Handle, [ref]$counters, $counters.cb)) {
                return [PSCustomObject]@{
                    PrivateWsMb = [Math]::Round($counters.PrivateWorkingSetSize.ToUInt64() / 1MB, 1)
                    CommitMb    = [Math]::Round($counters.PrivateUsage.ToUInt64() / 1MB, 1)
                }
            }
        } catch {
            # 回退至 CIM / WorkingSet64
        }
    }

    try {
        $perf = Get-CimInstance -ClassName Win32_PerfRawData_PerfProc_Process -Filter "IDProcess=$($Proc.Id)" -ErrorAction Stop
        if ($null -ne $perf -and $null -ne $perf.WorkingSetPrivate) {
            return [PSCustomObject]@{
                PrivateWsMb = [Math]::Round([double]$perf.WorkingSetPrivate / 1MB, 1)
                CommitMb    = $commitMb
            }
        }
    } catch {
    }

    return [PSCustomObject]@{
        PrivateWsMb = [Math]::Round($Proc.WorkingSet64 / 1MB, 1)
        CommitMb    = $commitMb
    }
}

function Show-Dashboard {
    try { Clear-Host } catch {}
    $binDir = Get-BinDir -BuildMode $script:Mode
    $modeColor = if ($script:Mode -eq 'Release') { 'Green' } else { 'Yellow' }

    Write-Host '============================================================' -ForegroundColor DarkCyan
    Write-Host '  AF-Desktop 一键开发启动与验收台' -ForegroundColor Cyan
    Write-Host '============================================================' -ForegroundColor DarkCyan
    Write-Host -NoNewline '  当前档位: '
    Write-Host $script:Mode -ForegroundColor $modeColor -NoNewline
    Write-Host "   |  二进制目录: $binDir" -ForegroundColor DarkGray
    Write-Host "  数据目录: $userDataRoot" -ForegroundColor DarkGray
    Write-Host "  离屏导出: $exportDir" -ForegroundColor DarkGray
    Write-Host '------------------------------------------------------------' -ForegroundColor DarkGray

    $procs = Get-Process -Name 'AF-Desktop', 'af-runtime', 'af-host', 'af-settings' -ErrorAction SilentlyContinue |
        Sort-Object ProcessName, Id
    if ($procs) {
        Write-Host '  运行中进程（实时内存，任务管理器同口径）:' -ForegroundColor White
        $totalPrivWs = 0.0
        $totalCommit = 0.0
        foreach ($p in $procs) {
            $mem = Get-ProcessMemoryMetrics -Proc $p
            $totalPrivWs += $mem.PrivateWsMb
            $totalCommit += $mem.CommitMb
            Write-Host ("    ● {0,-12} PID={1,-6} PrivateWS={2,5:N1} MB  Commit={3,5:N1} MB  Handles={4}" -f `
                $p.ProcessName, $p.Id, $mem.PrivateWsMb, $mem.CommitMb, $p.HandleCount) -ForegroundColor Green
        }
        Write-Host ("    合计 PrivateWS: {0:N1} MB  |  合计 Commit: {1:N1} MB" -f $totalPrivWs, $totalCommit) -ForegroundColor DarkGreen
    } else {
        Write-Host '  运行中进程: (未启动)' -ForegroundColor DarkGray
    }

    Write-Host '------------------------------------------------------------' -ForegroundColor DarkGray
    Write-Host '  [1] 一键启动单进程宿主 (AF-Desktop.exe)' -ForegroundColor White
    Write-Host '  [2] 打开设置控制中心 (AF-Desktop.exe --settings)' -ForegroundColor White
    Write-Host '  [3] 打开桌面媒体卡独立演示 (AF-Desktop.exe --desktop-card-demo)' -ForegroundColor White
    Write-Host '  [4] 一键停止全部 AFD 进程（防文件锁）' -ForegroundColor Yellow
    Write-Host '  [5] 重新编译当前档位 (af-desktop) 并重启 AF-Desktop.exe' -ForegroundColor Cyan
    Write-Host '  [6] 一键导出 4 图正交验收拼图 + 像素门禁并打开文件夹' -ForegroundColor Cyan
    Write-Host '  [7] 实时查看最新日志 (Ctrl+C 返回)' -ForegroundColor Gray
    Write-Host '  [8] 打开用户配置与日志文件夹 (%LOCALAPPDATA%\AF-Desktop)' -ForegroundColor Gray
    Write-Host '  [M] 切换 Release / Debug 档位    [R] 刷新状态    [0] 退出' -ForegroundColor DarkGray
    Write-Host '============================================================' -ForegroundColor DarkCyan
}

$script:Mode = $Mode
while ($true) {
    Show-Dashboard
    $raw = Read-Host '请输入选项'
    if ($null -eq $raw) { break }
    $choice = $raw.Trim()
    try {
        switch -Regex ($choice) {
            '^1$' { Start-Suite -BuildMode $script:Mode; Start-Sleep -Milliseconds 900 }
            '^2$' { Start-SettingsWindow -BuildMode $script:Mode; Start-Sleep -Milliseconds 600 }
            '^3$' { Start-DesktopCardDemo -BuildMode $script:Mode; Start-Sleep -Milliseconds 600 }
            '^4$' { Stop-AllAfdProcesses; Start-Sleep -Milliseconds 700 }
            '^5$' {
                Stop-AllAfdProcesses
                Build-Packages -BuildMode $script:Mode -Packages @('af-desktop')
                Start-Suite -BuildMode $script:Mode -SkipStaleCheck
                Read-Host '按回车返回菜单' | Out-Null
            }
            '^6$' { Export-OffscreenShots -BuildMode $script:Mode; Read-Host '按回车返回菜单' | Out-Null }
            '^7$' { Watch-LatestLog }
            '^8$' {
                New-Item -ItemType Directory -Force -Path $userDataRoot | Out-Null
                Start-Process explorer.exe $userDataRoot
            }
            '^[Mm]$' {
                $script:Mode = if ($script:Mode -eq 'Release') { 'Debug' } else { 'Release' }
            }
            '^[Rr]$|^$' { }
            '^[0Qq]$' { break }
            default { Write-Host "未知选项: $choice" -ForegroundColor Yellow; Start-Sleep -Milliseconds 600 }
        }
        if ($choice -match '^[0Qq]$') { break }
    } catch {
        Write-Host "`n[出错] $($_.Exception.Message)" -ForegroundColor Red
        Read-Host '按回车继续' | Out-Null
    }
}
