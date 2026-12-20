# Builds the native Windows WPF desktop client (eXe.exe) and optionally bundles
# the matching `exe.exe` device binary into `bin\exe.exe` under dist/windows-x86_64
# (separate directory so it never collides with `eXe.exe` on case-insensitive NTFS).
param(
  [string]$ExeBin = $env:EXE_BIN,
  [string]$OutDir = ""
)

$ErrorActionPreference = "Stop"
$Root = Resolve-Path (Join-Path $PSScriptRoot "..")
if (-not $OutDir) {
  $OutDir = Join-Path $Root "dist\windows-x86_64"
}

function Get-PeSubsystem([string]$Path) {
  $fs = [System.IO.File]::OpenRead($Path)
  try {
    $br = New-Object System.IO.BinaryReader($fs)
    $fs.Seek(0x3C, [System.IO.SeekOrigin]::Begin) | Out-Null
    $peOffset = $br.ReadInt32()
    # PE signature (4) + COFF header (20) + OptionalHeader.Subsystem offset (68) = 92
    $fs.Seek($peOffset + 92, [System.IO.SeekOrigin]::Begin) | Out-Null
    return $br.ReadUInt16()
  } finally {
    $fs.Dispose()
  }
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

$GuiExe = Join-Path $OutDir "eXe.exe"
if (-not (Test-Path $GuiExe)) {
  throw "missing built GUI executable at $GuiExe"
}
$guiSubsystem = Get-PeSubsystem $GuiExe
if ($guiSubsystem -ne 2) {
  throw "expected $GuiExe to be a Windows GUI binary (PE subsystem 2), got $guiSubsystem"
}

if (-not $ExeBin) {
  $candidate = Join-Path $Root "clients\target\x86_64-pc-windows-msvc\release\exe.exe"
  if (Test-Path $candidate) { $ExeBin = $candidate }
}
if ($ExeBin -and (Test-Path $ExeBin)) {
  $BinDir = Join-Path $OutDir "bin"
  New-Item -ItemType Directory -Force -Path $BinDir | Out-Null
  $BundledCli = Join-Path $BinDir "exe.exe"
  Copy-Item -Force $ExeBin $BundledCli
  $cliSubsystem = Get-PeSubsystem $BundledCli
  if ($cliSubsystem -ne 3) {
    throw "expected $BundledCli to be a Windows Console binary (PE subsystem 3), got $cliSubsystem"
  }
  $guiHash = (Get-FileHash $GuiExe -Algorithm SHA256).Hash
  $cliHash = (Get-FileHash $BundledCli -Algorithm SHA256).Hash
  if ($guiHash -eq $cliHash) {
    throw "GUI executable $GuiExe and bundled CLI $BundledCli have identical hashes"
  }
  Write-Host "embedded bin\exe.exe from $ExeBin"
}

Write-Host "built Windows desktop app in $OutDir"
