#Requires -RunAsAdministrator
# Lets other computers reach OpenStage Audio through Windows Firewall: UDP ports 47800 to
# 47803, and only from the same local network. -Remove takes that back.
param([switch] $Remove)
$ErrorActionPreference = 'Stop'

$rule = 'OpenStage Audio'
Get-NetFirewallRule -DisplayName $rule -ErrorAction SilentlyContinue | Remove-NetFirewallRule
if ($Remove) {
    'Windows Firewall no longer lets OpenStage Audio through.'
    return
}
New-NetFirewallRule -DisplayName $rule -Direction Inbound -Action Allow -Protocol UDP `
    -LocalPort 47800-47803 -RemoteAddress LocalSubnet | Out-Null
'Windows Firewall now lets in UDP ports 47800 to 47803 from the local network.'
