# Builds osa-devices, osa-capture and osa-send with ASIO support, in target/asio. That
# keeps them apart from programs built without it, which would replace them. The tool osa
# goes there too, so that it makes this osa-send start with Windows, and not another.
param(
    # Folder containing libclang.dll
    [Parameter(Mandatory)] [string] $LibClang,
    # ASIO SDK folder, the one containing "common" and "host"
    [Parameter(Mandatory)] [string] $AsioSdk,
    # Faster programs, for real use
    [switch] $Release
)

$sdk = (Resolve-Path $AsioSdk -ErrorAction Stop).Path.Replace('\', '/')
$clang = (Resolve-Path $LibClang -ErrorAction Stop).Path

$settings = @{
    LIBCLANG_PATH            = $clang
    CPAL_ASIO_DIR            = $sdk
    # SDK 2.3.5 includes its own headers from the SDK root, which CPAL does not add.
    CL                       = "-I`"$sdk`""
    # Microsoft's headers reject Clang older than 19. That is safe to skip here:
    # libclang only reads declarations, and MSVC compiles the code.
    BINDGEN_EXTRA_CLANG_ARGS = "`"-I$sdk`" -D_ALLOW_COMPILER_AND_STL_VERSION_MISMATCH"
}

$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { "$PSScriptRoot/../target" }

$previous = @{}
foreach ($name in $settings.Keys) {
    $previous[$name] = [Environment]::GetEnvironmentVariable($name)
    [Environment]::SetEnvironmentVariable($name, $settings[$name])
}
try {
    $buildProfile = if ($Release) { 'release' } else { 'dev' }
    cargo build --profile $buildProfile -p osa-devices -p osa-capture -p osa-send -p osa --features osa-devices/asio,osa-capture/asio,osa-send/asio --target-dir "$target/asio" --manifest-path "$PSScriptRoot/../Cargo.toml"
    $code = $LASTEXITCODE
} finally {
    foreach ($name in $previous.Keys) {
        [Environment]::SetEnvironmentVariable($name, $previous[$name])
    }
}
exit $code
