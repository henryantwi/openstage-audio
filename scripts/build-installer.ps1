# Builds "OpenStage Audio Setup.exe", the one file that people need. It holds the
# Controller, the virtual sound card, the sender, the mix player and the tool osa.
#
# The sender needs ASIO, to get all channels of a console. So this takes the same two
# folders as build-asio.ps1.
param(
    # Folder containing libclang.dll
    [Parameter(Mandatory)] [string] $LibClang,
    # ASIO SDK folder, the one containing "common" and "host"
    [Parameter(Mandatory)] [string] $AsioSdk,
    # Where to put the installer
    [string] $To = "$PSScriptRoot/../dist"
)
$ErrorActionPreference = 'Stop'

$root = (Resolve-Path "$PSScriptRoot/..").Path
$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { "$root/target" }

& "$PSScriptRoot/build-asio.ps1" -LibClang $LibClang -AsioSdk $AsioSdk -Release
if ($LASTEXITCODE -ne 0) { throw 'The programs with ASIO could not be built.' }
cargo build --release --manifest-path "$root/Cargo.toml" `
    -p osa-desktop -p osa-listen -p osa-asio-driver -p osa-setup
if ($LASTEXITCODE -ne 0) { throw 'The other programs could not be built.' }

$files = "$target/installer-files"
if (Test-Path $files) { Remove-Item "$files/*" } else { New-Item -ItemType Directory $files | Out-Null }
foreach ($name in 'osa-controller.exe', 'osa-soundcard.exe', 'osa-listen.exe', 'osa_asio.dll') {
    Copy-Item "$target/release/$name" $files
}
foreach ($name in 'osa-send.exe', 'osa.exe') {
    Copy-Item "$target/asio/release/$name" $files
}
foreach ($name in 'LICENSE-MIT', 'LICENSE-APACHE') {
    Copy-Item "$root/$name" "$files/$name.txt"
}

# The licenses of everything that is built in.
$all = cargo metadata --format-version 1 --manifest-path "$root/Cargo.toml" `
    --filter-platform x86_64-pc-windows-msvc | ConvertFrom-Json
$text = foreach ($package in $all.packages | Where-Object source | Sort-Object name, version) {
    '=' * 80
    "$($package.name) $($package.version)"
    "License: $($package.license)"
    if ($package.repository) { $package.repository }
    $folder = Split-Path $package.manifest_path
    Get-ChildItem $folder -File | Where-Object Name -Match '^(LICEN[CS]E|COPYING|NOTICE)' |
        ForEach-Object { ''; Get-Content -LiteralPath $_.FullName -Raw -Encoding UTF8 }
}
Set-Content "$files/THIRD-PARTY.txt" $text -Encoding UTF8

New-Item -ItemType Directory -Force $To | Out-Null
$installer = Join-Path (Resolve-Path $To) 'OpenStage Audio Setup.exe'
# It has no console, so PowerShell only waits for it if told to.
$process = Start-Process "$target/release/osa-setup.exe" -Wait -PassThru -NoNewWindow `
    -ArgumentList 'pack', "`"$files`"", "`"$installer`""
if ($process.ExitCode -ne 0) { throw 'The installer could not be put together.' }
"$installer ({0:N1} MB)" -f ((Get-Item $installer).Length / 1MB)
