# Сборка и упаковка версии: release\v<версия>\ — готовая к переносу папка.
param([string]$Version = "")

$ErrorActionPreference = "Stop"
Set-Location -LiteralPath $PSScriptRoot

if (-not $Version) {
    $toml = Get-Content Cargo.toml -Raw
    if ($toml -match 'version\s*=\s*"([\d\.]+)"') { $Version = $Matches[1] } else { throw "Не удалось определить версию" }
}

& .\build.ps1 -Release
if (-not $?) { throw "Сборка не удалась" }

$dest = Join-Path $PSScriptRoot "release\v$Version"
New-Item -ItemType Directory -Force -Path $dest | Out-Null
New-Item -ItemType Directory -Force -Path "$dest\vendor\inc" | Out-Null

Copy-Item "mercury-reader.exe" "$dest\mercury-reader.exe" -Force
Copy-Item "vendor\inc\M230.dll" "$dest\vendor\inc\M230.dll" -Force
Copy-Item "README.md" "$dest\README.md" -Force

# Читаем в UTF-8, иначе PS 5.1 портит кириллицу в here-string
$instructions = [System.IO.File]::ReadAllText((Join-Path $PSScriptRoot "packaging_instructions.txt"), [System.Text.Encoding]::UTF8)
$instructions = $instructions.Replace("{VERSION}", $Version)
[System.IO.File]::WriteAllText("$dest\КАК_ЗАПУСКАТЬ.txt", $instructions, (New-Object System.Text.UTF8Encoding($true)))

Write-Host "OK: release\v$Version"
Get-ChildItem $dest -Recurse -File | ForEach-Object { Write-Host ("  " + $_.FullName.Substring($dest.Length + 1) + "  (" + [math]::Round($_.Length / 1KB) + " KB)") }