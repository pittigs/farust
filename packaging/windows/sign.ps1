<#
  Phase 112: optional Windows Authenticode signing for executables and MSI installers.

  Usage:
    pwsh packaging/windows/sign.ps1 target/release/farust.exe target/release/frontier-rift.exe
    pwsh packaging/windows/sign.ps1 dist/frontier-rift-1.0.0-windows-x64.msi

  Runs only when signing secrets are present in the environment; exits 0 cleanly when
  they are unset (no certificate configured yet). Never prints secret values.

  Environment variables (optional):
    WINDOWS_CERT_PFX_BASE64  Base64-encoded Authenticode .pfx / .p12 certificate
    WINDOWS_CERT_PASSWORD    Password unlocking the .pfx certificate
    WINDOWS_TIMESTAMP_URL    RFC 3161 timestamp server URL (default: http://timestamp.digicert.com)
#>
param(
  [Parameter(Mandatory = $true, ValueFromRemainingArguments = $true)]
  [string[]]$Files
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$missing = @()
if (-not $env:WINDOWS_CERT_PFX_BASE64) { $missing += 'WINDOWS_CERT_PFX_BASE64' }
if (-not $env:WINDOWS_CERT_PASSWORD) { $missing += 'WINDOWS_CERT_PASSWORD' }

# Fail closed: no secret at all means "signing not set up yet" and is skipped; only one of the
# two is a misconfiguration and must not quietly ship unsigned files.
if ($missing.Count -eq 2) {
  Write-Host "[sign] Windows signing secrets not configured; skipping Authenticode signing."
  exit 0
}
if ($missing.Count -gt 0) {
  Write-Error "[sign] Windows signing partly configured (unset: $($missing -join ', ')); refusing to continue."
  exit 1
}

foreach ($f in $Files) {
  if (-not (Test-Path -LiteralPath $f)) {
    throw "[sign] target not found: $f"
  }
}

function Find-SignTool {
  $cmd = Get-Command signtool.exe -ErrorAction SilentlyContinue
  if ($cmd) { return $cmd.Source }
  $roots = @()
  if (${env:ProgramFiles(x86)}) { $roots += Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin' }
  if ($env:ProgramFiles) { $roots += Join-Path $env:ProgramFiles 'Windows Kits\10\bin' }
  $archPref = if ($env:PROCESSOR_ARCHITECTURE -eq 'ARM64') { @('arm64', 'x64', 'x86') } else { @('x64', 'arm64', 'x86') }
  foreach ($root in $roots) {
    if (-not (Test-Path $root)) { continue }
    $versions = Get-ChildItem -Directory $root | Sort-Object Name -Descending
    foreach ($ver in $versions) {
      foreach ($arch in $archPref) {
        $cand = Join-Path $ver.FullName "$arch\signtool.exe"
        if (Test-Path $cand) { return $cand }
      }
    }
  }
  throw '[sign] signtool.exe not found on PATH or in Windows Kits 10'
}

$signtool = Find-SignTool
$timestampUrl = if ($env:WINDOWS_TIMESTAMP_URL) { $env:WINDOWS_TIMESTAMP_URL } else { 'http://timestamp.digicert.com' }
$pfx = Join-Path ([System.IO.Path]::GetTempPath()) ("frontier-rift-sign-" + [System.Guid]::NewGuid().ToString('N') + '.pfx')

try {
  $bytes = [System.Convert]::FromBase64String($env:WINDOWS_CERT_PFX_BASE64)
  [System.IO.File]::WriteAllBytes($pfx, $bytes)
  foreach ($f in $Files) {
    $resolved = (Resolve-Path -LiteralPath $f).Path
    Write-Host "[sign] signtool sign: $resolved"
    & $signtool sign /fd SHA256 /tr $timestampUrl /td SHA256 `
      /f $pfx /p $env:WINDOWS_CERT_PASSWORD `
      /d 'Frontier Rift' /du 'https://frontierrift.eu' `
      $resolved
    if ($LASTEXITCODE -ne 0) { throw "signtool sign failed for $resolved (exit code $LASTEXITCODE)" }

    & $signtool verify /pa /v $resolved
    if ($LASTEXITCODE -ne 0) { throw "signtool verify failed for $resolved (exit code $LASTEXITCODE)" }
  }
} finally {
  if (Test-Path -LiteralPath $pfx) {
    Remove-Item -LiteralPath $pfx -Force -ErrorAction SilentlyContinue
  }
}
