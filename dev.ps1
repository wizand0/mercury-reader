param([string]$CargoArgs = "test")
$ErrorActionPreference = "Continue"
Set-Location -LiteralPath $PSScriptRoot
. .\vcenv.ps1
cmd /c "cargo $CargoArgs 2>&1"
exit $LASTEXITCODE