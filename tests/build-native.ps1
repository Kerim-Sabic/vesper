param([switch]$SkipTests)
$ErrorActionPreference = "Stop"
Set-Location (Split-Path $PSScriptRoot -Parent)
$oldFlags=$env:CARGO_ENCODED_RUSTFLAGS
$oldTarget=$env:CARGO_BUILD_TARGET
try {
    $env:CARGO_BUILD_TARGET = "x86_64-pc-windows-msvc"
    $env:CARGO_ENCODED_RUSTFLAGS = "--remap-path-prefix=$HOME=/local"+[char]31+"--remap-path-prefix=$PWD=/project"+[char]31+"-Ctarget-feature=+crt-static"
    if ($env:CARGO_TARGET_DIR) {
        $env:CARGO_ENCODED_RUSTFLAGS += [char]31+"--remap-path-prefix=$env:CARGO_TARGET_DIR=/build"
    }
    cargo build --locked --release
    if ($LASTEXITCODE) {throw "Native build failed"}
    python tests/native-package.py
    if ($LASTEXITCODE) {throw "Package or notice verification failed"}
    if (!$SkipTests) {
        cargo test --locked --release -- --test-threads=1
        if ($LASTEXITCODE) {throw "Call tests failed"}
        foreach ($part in "audio","video","files") {
            cargo test --release --manifest-path "native/$part/Cargo.toml" -- --test-threads=1
            if ($LASTEXITCODE) {throw "$part tests failed"}
        }
        & .\tests\native-check.ps1 -Exe .\dist\native-0.4.2\Vesper-0.4.2-Windows-x64.exe
    }
} finally {
    $env:CARGO_BUILD_TARGET=$oldTarget
    $env:CARGO_ENCODED_RUSTFLAGS=$oldFlags
}
