<#
  Phase 167: Windows packaging. Stages one folder and builds both downloads from it:

    dist/frontier-rift-<version>-windows-<x86_64|aarch64>.zip   portable (unzip and run)
    dist/frontier-rift-<version>-windows-<x64|arm64>.msi        installer (WiX v5)

  pwsh packaging/windows/package.ps1              # cargo build --release, zip and MSI
  pwsh packaging/windows/package.ps1 -SkipBuild   # use the existing target/release/farust.exe
  pwsh packaging/windows/package.ps1 -NoMsi       # zip only (no WiX needed)
  ... -NoZip -MsiVersion 0.1.1 -MsiOut target/msi/upgrade.msi   # MSI with another version (CI upgrade test)

  The MSI needs the WiX v5 dotnet tool and its UI extension:
    dotnet tool install --global wix --version 5.0.2
    wix extension add -g WixToolset.UI.wixext/5.0.2

  The staged layout matches packaging/package.sh (farust.exe, frontier-rift.exe, README.md,
  LICENSE, FIRST-RUN.txt, docs/, scripts/, missions/, examples/mods/, content/farust-content/).
  No Forged Alliance data.
  Phase 177: frontier-rift.exe is the console-less launcher the shortcuts start (farust.exe
  stays the console program for command lines), and content/farust-content is the bundled
  original-factions package without its src/ authoring sources, verified with
  `farust.exe asset check` (needs a binary this machine can run; skipped otherwise).
  Set FARUST_BUILD_ID (tag or commit) to stamp `farust version`.
#>
param(
  [switch]$SkipBuild,
  [switch]$NoZip,
  [switch]$NoMsi,
  # farust.exe to package (default target/release/farust.exe).
  [string]$Exe,
  # x86_64 or aarch64; read from `farust version` when omitted.
  [string]$Arch,
  # MSI ProductVersion override (three numeric fields).
  [string]$MsiVersion,
  # MSI output path override.
  [string]$MsiOut
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$repo = (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path
Set-Location $repo

$version = (Select-String -Path Cargo.toml -Pattern '^version = "(.*)"' | Select-Object -First 1).Matches[0].Groups[1].Value
if (-not $version) { throw 'could not read the version from Cargo.toml' }

if (-not $SkipBuild) {
  cargo build --release --locked
  if ($LASTEXITCODE -ne 0) { throw "cargo build failed ($LASTEXITCODE)" }
}
if (-not $Exe) { $Exe = Join-Path $repo 'target/release/farust.exe' }
if (-not (Test-Path $Exe)) { throw "$Exe not found (build it, or pass -Exe)" }
$launcher = Join-Path (Split-Path $Exe -Parent) 'frontier-rift.exe'
if (-not (Test-Path $launcher)) { throw "$launcher not found (cargo build --release builds it next to farust.exe)" }

if (-not $Arch) {
  # x86_64 or aarch64 (Windows on ARM), as `farust version` reports it.
  $Arch = [regex]::Match((& $Exe version | Out-String), ', windows/([a-z0-9_]+), build').Groups[1].Value
  if (-not $Arch) { throw 'could not read the architecture from farust version' }
}
$msiArch = @{ x86_64 = 'x64'; aarch64 = 'arm64' }[$Arch]
if (-not $msiArch) { throw "unsupported Windows architecture '$Arch'" }

# ---- stage (same layout as packaging/package.sh) ------------------------------------------
$name = "frontier-rift-$version-windows-$Arch"
New-Item -ItemType Directory -Force -Path dist | Out-Null
$stage = Join-Path (Resolve-Path dist).Path $name
if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
foreach ($d in 'docs', 'missions', 'examples', 'scripts') {
  New-Item -ItemType Directory -Force -Path (Join-Path $stage $d) | Out-Null
}
Copy-Item $Exe (Join-Path $stage 'farust.exe')
Copy-Item $launcher (Join-Path $stage 'frontier-rift.exe')
Copy-Item README.md, LICENSE, packaging/FIRST-RUN.txt $stage
Copy-Item docs/PLAN.md, docs/RELEASE.md, docs/CHANGELOG.md, docs/TWO-MACHINES.md (Join-Path $stage 'docs')
Copy-Item scripts/two-machines.sh (Join-Path $stage 'scripts')
Copy-Item missions/*.farust-mission (Join-Path $stage 'missions')
Copy-Item -Recurse examples/mods (Join-Path $stage 'examples')
# Phase 177: the content package, runtime files only (no src/: Python kit scripts and art masters).
$content = Join-Path $stage 'content/farust-content'
New-Item -ItemType Directory -Force -Path (Join-Path $stage 'content') | Out-Null
Copy-Item -Recurse content/farust-content $content
$authoring = Join-Path $content 'src'
if (Test-Path $authoring) { Remove-Item -Recurse -Force $authoring }
Get-ChildItem $content -Recurse -Force -Filter '.*' | Remove-Item -Recurse -Force
if (-not (Test-Path (Join-Path $content 'mod_info.lua'))) { throw "content package missing in $content" }
$check = & $Exe asset check $content 2>&1 | Out-String
if ($LASTEXITCODE -ne 0) { throw "farust.exe asset check failed for the staged content ($LASTEXITCODE): $check" }
Write-Output "content: $($check.Trim())"

# ---- portable zip -------------------------------------------------------------------------
if (-not $NoZip) {
  $zip = Join-Path $repo "dist/$name.zip"
  if (Test-Path $zip) { Remove-Item -Force $zip }
  Compress-Archive -Path $stage -DestinationPath $zip
  Write-Output "dist/$name.zip"
}

# ---- MSI ----------------------------------------------------------------------------------
if ($NoMsi) { return }

function ConvertTo-Rtf([string]$Text) {
  # One RTF paragraph per line (LICENSE keeps each paragraph on one line); non-ASCII as \uN?.
  $sb = [System.Text.StringBuilder]::new()
  [void]$sb.Append('{\rtf1\ansi\ansicpg1252\deff0\uc1{\fonttbl{\f0\fswiss\fcharset0 Segoe UI;}}\f0\fs16' + "`n")
  [void]$sb.Append('{\b Frontier Rift is free software under the GNU General Public License, version 3 or ')
  [void]$sb.Append('(at your option) any later version. It needs your own copy of Supreme Commander: ')
  [void]$sb.Append('Forged Alliance, which is not included.}\par\par' + "`n")
  foreach ($line in ($Text -replace "`r`n", "`n").TrimEnd("`n").Split("`n")) {
    foreach ($ch in $line.ToCharArray()) {
      $c = [int]$ch
      if ($ch -eq '\' -or $ch -eq '{' -or $ch -eq '}') { [void]$sb.Append('\').Append($ch) }
      elseif ($c -ge 32 -and $c -lt 127) { [void]$sb.Append($ch) }
      elseif ($c -eq 9) { [void]$sb.Append('\tab ') }
      elseif ($c -ge 127) { [void]$sb.Append('\u').Append($(if ($c -gt 32767) { $c - 65536 } else { $c })).Append('?') }
    }
    [void]$sb.Append('\par' + "`n")
  }
  [void]$sb.Append('}')
  $sb.ToString()
}

if (-not (Get-Command wix -ErrorAction SilentlyContinue)) {
  throw 'wix not found: dotnet tool install --global wix --version 5.0.2; wix extension add -g WixToolset.UI.wixext/5.0.2'
}
if (-not $MsiVersion) { $MsiVersion = & (Join-Path $PSScriptRoot 'msi-version.ps1') $version }
if (-not $MsiOut) { $MsiOut = "dist/frontier-rift-$version-windows-$msiArch.msi" }

$work = Join-Path $repo "target/msi/$msiArch"
New-Item -ItemType Directory -Force -Path $work | Out-Null
$rtf = Join-Path $work 'license.rtf'
[System.IO.File]::WriteAllText($rtf, (ConvertTo-Rtf (Get-Content LICENSE -Raw -Encoding utf8)), [System.Text.Encoding]::ASCII)

wix build (Join-Path $PSScriptRoot 'frontier-rift.wxs') `
  -arch $msiArch `
  -ext WixToolset.UI.wixext `
  -d "ProductVersion=$MsiVersion" `
  -d "CargoVersion=$version" `
  -d "StageDir=$stage" `
  -d "RepoDir=$repo" `
  -d "LicenseRtf=$rtf" `
  -intermediatefolder (Join-Path $work 'obj') `
  -o $MsiOut
if ($LASTEXITCODE -ne 0) { throw "wix build failed ($LASTEXITCODE)" }
Write-Output $MsiOut
