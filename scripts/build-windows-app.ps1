# Builds the native Windows WPF desktop client (eXe.exe) and optionally bundles
# the matching `exe.exe` device binary beside it into dist/windows-x86_64.
param(
  [string]$ExeBin = $env:EXE_BIN,
  [string]$OutDir = ""
)

$ErrorActionPreference = "Stop"
$Root = Resolve-Path (Join-Path $PSScriptRoot "..")
if (-not $OutDir) {
  $OutDir = Join-Path $Root "dist\windows-x86_64"
}

if (Test-Path $OutDir) {
  Remove-Item -Recurse -Force $OutDir
}
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null

dotnet publish (Join-Path $Root "clients\windows\ExeApp.csproj") `
  -c Release `
  -r win-x64 `
  --self-contained true `
  -p:PublishSingleFile=true `
  -p:IncludeNativeLibrariesForSelfExtract=true `
  -p:DebugType=None `
  -o $OutDir

if (-not $ExeBin) {
  $candidate = Join-Path $Root "clients\target\x86_64-pc-windows-msvc\release\exe.exe"
  if (Test-Path $candidate) { $ExeBin = $candidate }
}
if ($ExeBin -and (Test-Path $ExeBin)) {
  Copy-Item -Force $ExeBin (Join-Path $OutDir "exe.exe")
  Write-Host "embedded exe.exe from $ExeBin"
}

Write-Host "built Windows desktop app in $OutDir"
