# Сборка 32-битного exe (Win7+, toolchain 1.77.2 зафиксирован в rust-toolchain.toml)
param([switch]$Release)

$ErrorActionPreference = "Stop"
Set-Location -LiteralPath $PSScriptRoot
. .\vcenv.ps1

if ($Release) {
    cargo build --release
    $exe = "target\i686-pc-windows-msvc\release\mercury-reader.exe"
} else {
    cargo build
    $exe = "target\i686-pc-windows-msvc\debug\mercury-reader.exe"
}

if ($?) {
    Copy-Item -LiteralPath $exe -Destination "mercury-reader.exe" -Force
    Write-Host "OK: $exe -> mercury-reader.exe"
}