#requires -Version 7.0
# 为托管 runner 安装 Windows SDK 28000 的桌面 C++ x64 组件。

$ErrorActionPreference = 'Stop'
$sdkRoot = (Get-ItemProperty -LiteralPath 'HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows Kits\Installed Roots' -Name KitsRoot10).KitsRoot10
$sdkLibrary = Join-Path $sdkRoot 'Lib\10.0.28000.0\um\x64\kernel32.lib'
if (Test-Path -LiteralPath $sdkLibrary -PathType Leaf) {
    Write-Output 'Windows SDK 28000 已可用。'
    return
}

$installer = Join-Path $env:RUNNER_TEMP 'winsdksetup-10.0.28000.2957.exe'
$log = Join-Path $env:RUNNER_TEMP 'winsdk-28000-install.log'
$url = 'https://download.microsoft.com/download/e6cfffdc-0d3e-4c6c-96d7-d491da459a07/KIT_BUNDLE_WINDOWSSDK_MEDIACREATION/winsdksetup.exe'
$expectedHash = 'e8e264aca8bc34abdf592352bf09f986a85cdb96db0efba405ca9e149181fe61'
Invoke-WebRequest -Uri $url -OutFile $installer -TimeoutSec 120
$signature = Get-AuthenticodeSignature -LiteralPath $installer
if ((Get-FileHash -LiteralPath $installer -Algorithm SHA256).Hash -ne $expectedHash -or
    $signature.Status -ne 'Valid' -or $signature.SignerCertificate.Subject -notmatch 'CN=Microsoft Corporation') {
    throw 'Windows SDK 安装程序签名或 SHA-256 校验失败。'
}

$arguments = @('/quiet', '/norestart', '/features', 'OptionId.DesktopCPPx64', '/log', ('"{0}"' -f $log))
$process = Start-Process -FilePath $installer -ArgumentList $arguments -WindowStyle Hidden -PassThru -Wait
if ($process.ExitCode -notin @(0, 3010) -or -not (Test-Path -LiteralPath $sdkLibrary -PathType Leaf)) {
    if (Test-Path -LiteralPath $log -PathType Leaf) {
        Get-Content -LiteralPath $log -Tail 35
    }
    throw "Windows SDK 28000 安装失败，退出码为 $($process.ExitCode)。"
}
Write-Output 'Windows SDK 28000 已安装。'
