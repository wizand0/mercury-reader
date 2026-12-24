# Настройка окружения MSVC 14.16 (Win7-совместимый набор) для сборки i686.
# Подключается через dot-sourcing: . .\vcenv.ps1
$vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
$vsPath = & $vswhere -latest -products * -property installationPath
$vcvars = Join-Path $vsPath "VC\Auxiliary\Build\vcvarsall.bat"
if (-not (Test-Path $vcvars)) { throw "Не найден vcvarsall.bat: $vcvars" }

function Get-VcEnv([string]$arch) {
    $dump = cmd /c "`"$vcvars`" $arch -vcvars_ver=14.16 >nul 2>&1 && set"
    $map = @{}
    foreach ($line in $dump) {
        if ($line -match '^([^=]+)=(.*)$') { $map[$Matches[1]] = $Matches[2] }
    }
    return $map
}

$hostEnv = Get-VcEnv "x64"
$targetEnv = Get-VcEnv "x64_x86"
# PATH — x86-инструменты (cl для cc-крейтов собирает x86); LIB/INCLUDE — x86
Set-Item -Path "Env:\PATH" -Value $targetEnv['PATH']
Set-Item -Path "Env:\INCLUDE" -Value $targetEnv['INCLUDE']
Set-Item -Path "Env:\LIB" -Value $targetEnv['LIB']
if ($targetEnv.ContainsKey('LIBPATH')) { Set-Item -Path "Env:\LIBPATH" -Value $targetEnv['LIBPATH'] }

# Хостовые артефакты (build-скрипты): x64-линкер + x64 LIB/INCLUDE через обёртку;
# целевой i686: x86-линкер из PATH (vcvars x64_x86) + x86 LIB.
$msvcRoot = Join-Path $vsPath "VC\Tools\MSVC\14.16.27023"
$hostLink = Join-Path $msvcRoot "bin\HostX64\x64\link.exe"
$wrapper = Join-Path $PSScriptRoot "host-link.cmd"
@"
@echo off
set "LIB=$($hostEnv['LIB'])"
set "INCLUDE=$($hostEnv['INCLUDE'])"
"$hostLink" %*
"@ | Set-Content -LiteralPath $wrapper -Encoding ASCII
$env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER = $wrapper