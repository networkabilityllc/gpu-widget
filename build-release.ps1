# Builds an executable that is safe to share. A plain `cargo build --release`
# embeds source paths such as C:\Users\<name>\.cargo in the file; this replaces
# them with neutral names, then checks that none are left.
$ErrorActionPreference = 'Stop'

$profileDir = $env:USERPROFILE.TrimEnd('\')
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME.TrimEnd('\') } else { "$profileDir\.cargo" }
$sysroot = (& rustc --print sysroot).Trim()
if ($LASTEXITCODE -ne 0) { throw 'rustc was not found.' }

# When several prefixes match, rustc uses the last one, so list the broadest first.
$flags = @(
    "--remap-path-prefix=$profileDir=home"
    "--remap-path-prefix=$cargoHome=cargo"
    "--remap-path-prefix=$sysroot=rust"
    "--remap-path-prefix=$PSScriptRoot=gpu-widget"
)

$previous = $env:CARGO_ENCODED_RUSTFLAGS
Push-Location $PSScriptRoot
try {
    # This variable separates flags with 0x1F, so paths may contain spaces.
    $env:CARGO_ENCODED_RUSTFLAGS = $flags -join [char]0x1F
    # A separate folder keeps these flags from forcing rebuilds of normal builds.
    & cargo build --release --locked --target-dir "$PSScriptRoot\target\dist"
    if ($LASTEXITCODE -ne 0) { throw 'The build failed.' }
}
finally {
    $env:CARGO_ENCODED_RUSTFLAGS = $previous
    Pop-Location
}

$exe = "$PSScriptRoot\target\dist\release\gpu-widget.exe"
$bytes = [IO.File]::ReadAllBytes($exe)
# UTF-16 text can start at an odd or even offset, so check both.
$contents = @(
    [Text.Encoding]::GetEncoding(28591).GetString($bytes)
    [Text.Encoding]::Unicode.GetString($bytes)
    [Text.Encoding]::Unicode.GetString($bytes, 1, $bytes.Length - 1)
)
foreach ($private in $profileDir, $profileDir.Replace('\', '/'), $cargoHome, $sysroot, $PSScriptRoot) {
    foreach ($text in $contents) {
        if ($text.IndexOf($private, [StringComparison]::OrdinalIgnoreCase) -ge 0) {
            throw "Do not share this build: it still contains the path $private"
        }
    }
}
Write-Host "Ready to share, no personal paths found: $exe"
