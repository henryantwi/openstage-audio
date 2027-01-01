#Requires -RunAsAdministrator
# Installs or removes the OpenStage Audio ASIO driver. Close your DAW first.
#
# -AllowNetwork also lets other computers through Windows Firewall: UDP ports 47800 to
# 47803, and only from the same local network. -Uninstall removes that rule too.
# To do only that, on computers without a DAW, use allow-network.ps1.
param(
    [string] $Dll,
    [switch] $AllowNetwork,
    [switch] $Uninstall
)
$ErrorActionPreference = 'Stop'

$folder = Join-Path $env:ProgramFiles 'OpenStage Audio'
$installed = Join-Path $folder 'osa_asio.dll'
$rule = 'OpenStage Audio'

function Invoke-Regsvr32([string[]] $Options) {
    $process = Start-Process regsvr32.exe -Wait -PassThru -ArgumentList ($Options + "`"$installed`"")
    if ($process.ExitCode -ne 0) { throw "regsvr32 failed with code $($process.ExitCode)" }
}

function Remove-Rule {
    Get-NetFirewallRule -DisplayName $rule -ErrorAction SilentlyContinue | Remove-NetFirewallRule
}

if ($Uninstall) {
    Remove-Rule
    if (-not (Test-Path $installed)) { 'OpenStage Audio is not installed.'; return }
    Invoke-Regsvr32 '/s', '/u'
    Remove-Item $installed
    if (-not (Get-ChildItem $folder)) { Remove-Item $folder }
    'OpenStage Audio was removed.'
    return
}

if (-not $Dll) {
    # Next to this script when packaged, or where Cargo builds it.
    $places = "$PSScriptRoot\osa_asio.dll", "$PSScriptRoot\..\target\release\osa_asio.dll"
    $Dll = $places | Where-Object { Test-Path $_ } | Select-Object -First 1
    if (-not $Dll) { throw 'osa_asio.dll was not found. Build it, or pass its path with -Dll.' }
}
$source = (Resolve-Path $Dll).Path
New-Item -ItemType Directory -Force $folder | Out-Null
try {
    Copy-Item $source $installed
} catch [System.IO.IOException] {
    throw 'The driver is in use. Close your DAW and try again.'
}
Invoke-Regsvr32 '/s'
"OpenStage Audio was installed in $folder."

if ($AllowNetwork) {
    Remove-Rule
    New-NetFirewallRule -DisplayName $rule -Direction Inbound -Action Allow -Protocol UDP `
        -LocalPort 47800-47803 -RemoteAddress LocalSubnet | Out-Null
    'Windows Firewall now lets in UDP ports 47800 to 47803 from the local network.'
}
