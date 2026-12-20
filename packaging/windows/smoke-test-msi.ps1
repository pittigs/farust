<#
  Phase 167: installs, checks and removes the Frontier Rift MSI (CI, elevated runner).

    pwsh packaging/windows/smoke-test-msi.ps1 -Msi dist/frontier-rift-1.0.0-windows-x64.msi [-TestUpgrade]

  1. silent install (msiexec /i /qn, verbose log): files in Program Files\Frontier Rift,
     `farust.exe version` runs, the content package passes `farust.exe asset check`, the
     launcher forwards `version` and its exit code, Start menu and desktop shortcuts point at
     frontier-rift.exe (Phase 177: the console-less launcher), one
     Add/Remove Programs entry with publisher, version, icon and https://frontierrift.eu;
  2. with -TestUpgrade: builds the same package as MSI version patch + 1 (package.ps1 -SkipBuild,
     so after package.ps1 ran), which replaces the first one in place (still one entry, new
     version); the older MSI then refuses to install (downgrade blocked);
  3. silent uninstall (msiexec /x /qn): files, shortcuts and the entry are gone.

  Logs go to target/msi/logs (uploaded by CI on failure).
#>
param(
  [Parameter(Mandatory = $true)][string]$Msi,
  [switch]$TestUpgrade
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$repo = (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path
$Msi = (Resolve-Path $Msi).Path
$logs = Join-Path $repo 'target/msi/logs'
New-Item -ItemType Directory -Force -Path $logs | Out-Null

$cargoVersion = (Select-String -Path (Join-Path $repo Cargo.toml) -Pattern '^version = "(.*)"' | Select-Object -First 1).Matches[0].Groups[1].Value
$msiVersion = & (Join-Path $PSScriptRoot 'msi-version.ps1') $cargoVersion
if ($TestUpgrade) {
  $f = $msiVersion.Split('.')
  $upgradeVersion = "$($f[0]).$($f[1]).$([int]$f[2] + 1)"
  $upgradeMsi = Join-Path $repo 'target/msi/upgrade-test.msi'
  & (Join-Path $PSScriptRoot 'package.ps1') -SkipBuild -NoZip -MsiVersion $upgradeVersion -MsiOut $upgradeMsi
}

# Native Program Files (x64 and arm64 packages both install there).
$programFiles = if ($env:ProgramW6432) { $env:ProgramW6432 } else { $env:ProgramFiles }
$dir = Join-Path $programFiles 'Frontier Rift'
$exe = Join-Path $dir 'farust.exe'
$launcher = Join-Path $dir 'frontier-rift.exe'
$startLnk = Join-Path $env:ProgramData 'Microsoft\Windows\Start Menu\Programs\Frontier Rift.lnk'
$desktopLnk = Join-Path $env:PUBLIC 'Desktop\Frontier Rift.lnk'
$regKey = 'HKLM:\SOFTWARE\Frontier Rift project\Frontier Rift'

function Invoke-Msiexec([string[]]$MsiArgs, [string]$Log) {
  $all = $MsiArgs + @('/qn', '/norestart', '/l*v', "`"$Log`"")
  Write-Host "msiexec $($all -join ' ')"
  $p = Start-Process -FilePath msiexec.exe -ArgumentList $all -Wait -PassThru
  $p.ExitCode
}

function Assert-Ok([int]$Code, [string]$What, [string]$Log) {
  # 3010 = success, reboot required.
  if ($Code -ne 0 -and $Code -ne 3010) {
    if (Test-Path $Log) { Get-Content $Log -Tail 60 | Write-Host }
    throw "$What failed: msiexec exit code $Code (log: $Log)"
  }
}

function Get-ArpEntries {
  $roots = 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\*',
           'HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\*'
  @(Get-ItemProperty $roots -ErrorAction SilentlyContinue |
      Where-Object { $_.PSObject.Properties['DisplayName'] -and $_.DisplayName -eq 'Frontier Rift' })
}

function Get-LnkTarget([string]$Path) {
  (New-Object -ComObject WScript.Shell).CreateShortcut($Path).TargetPath
}

function Assert-Installed([string]$Version) {
  foreach ($f in 'farust.exe', 'frontier-rift.exe', 'README.md', 'LICENSE', 'FIRST-RUN.txt', 'docs\PLAN.md', 'docs\TWO-MACHINES.md', 'scripts\two-machines.sh', 'content\farust-content\mod_info.lua') {
    if (-not (Test-Path (Join-Path $dir $f))) { throw "missing after install: $dir\$f" }
  }
  if (@(Get-ChildItem (Join-Path $dir 'missions') -Filter *.farust-mission).Count -eq 0) { throw 'no missions installed' }
  if (@(Get-ChildItem (Join-Path $dir 'examples\mods') -Recurse -File).Count -eq 0) { throw 'no example mods installed' }

  $out = & $exe version | Out-String
  if ($LASTEXITCODE -ne 0) { throw "farust.exe version failed ($LASTEXITCODE)" }
  Write-Host "installed: $($out.Trim())"
  if ($out -notmatch 'farust') { throw "unexpected farust.exe version output: $out" }

  # Phase 177: the bundled content package is complete (every file against its manifest) and
  # ships no authoring sources.
  $content = Join-Path $dir 'content\farust-content'
  if (Test-Path (Join-Path $content 'src')) { throw "authoring sources installed: $content\src" }
  $check = & $exe asset check $content | Out-String
  if ($LASTEXITCODE -ne 0) { throw "farust.exe asset check failed on the installed content ($LASTEXITCODE): $check" }
  Write-Host "content: $($check.Trim())"

  # The launcher (GUI subsystem) waits for farust.exe and passes arguments, output
  # redirection and the exit code through.
  $lout = Join-Path $logs 'launcher-version.txt'
  $p = Start-Process -FilePath $launcher -ArgumentList 'version' -Wait -PassThru -NoNewWindow -RedirectStandardOutput $lout
  if ($p.ExitCode -ne 0) { throw "frontier-rift.exe version exited with $($p.ExitCode)" }
  if ((Get-Content $lout -Raw) -notmatch 'farust') { throw "frontier-rift.exe version printed: $(Get-Content $lout -Raw)" }
  $p = Start-Process -FilePath $launcher -ArgumentList 'no-such-command' -Wait -PassThru -NoNewWindow -RedirectStandardError (Join-Path $logs 'launcher-err.txt')
  if ($p.ExitCode -eq 0) { throw 'frontier-rift.exe lost the exit code of a failing command' }

  foreach ($lnk in $startLnk, $desktopLnk) {
    if (-not (Test-Path $lnk)) { throw "shortcut missing: $lnk" }
    $target = Get-LnkTarget $lnk
    if ($target -ne $launcher) { throw "shortcut $lnk points at '$target', not '$launcher'" }
  }

  $arp = Get-ArpEntries
  if ($arp.Count -ne 1) { throw "expected one Add/Remove Programs entry, found $($arp.Count)" }
  $e = $arp[0]
  $expect = @{
    Publisher      = 'Frontier Rift project'
    DisplayVersion = $Version
    HelpLink       = 'https://frontierrift.eu'
    URLInfoAbout   = 'https://frontierrift.eu'
  }
  foreach ($k in $expect.Keys) {
    $v = if ($e.PSObject.Properties[$k]) { $e.$k } else { $null }
    if ($v -ne $expect[$k]) { throw "Add/Remove Programs $k is '$v', expected '$($expect[$k])'" }
  }
  # Windows Installer keeps the ARPPRODUCTICON of an MSI product as ProductIcon under
  # Installer\Products (the Uninstall key has a DisplayIcon only for non-MSI installers).
  $icon = if ($e.PSObject.Properties['DisplayIcon'] -and $e.DisplayIcon) { $e.DisplayIcon } else { $null }
  if (-not $icon) {
    $icon = Get-ChildItem 'HKLM:\SOFTWARE\Classes\Installer\Products' -ErrorAction SilentlyContinue |
      ForEach-Object { Get-ItemProperty $_.PSPath } |
      Where-Object { $_.PSObject.Properties['ProductName'] -and $_.ProductName -eq $e.DisplayName -and
                     $_.PSObject.Properties['ProductIcon'] -and $_.ProductIcon } |
      Select-Object -First 1 -ExpandProperty ProductIcon
  }
  if (-not $icon) { throw 'Add/Remove Programs entry has no icon' }
  Write-Host "Add/Remove Programs: $($e.DisplayName) $($e.DisplayVersion), $($e.Publisher), icon $icon"
}

# ---- 1. install ---------------------------------------------------------------------------
if (Get-ArpEntries) { throw 'Frontier Rift is already installed on this machine; uninstall it first' }
$log = Join-Path $logs 'install.log'
Assert-Ok (Invoke-Msiexec @('/i', "`"$Msi`"") $log) 'install' $log
Assert-Installed $msiVersion
$installed = $Msi

# ---- 2. upgrade in place, downgrade refused -----------------------------------------------
if ($TestUpgrade) {
  $log = Join-Path $logs 'upgrade.log'
  Assert-Ok (Invoke-Msiexec @('/i', "`"$upgradeMsi`"") $log) 'upgrade' $log
  Assert-Installed $upgradeVersion
  $installed = $upgradeMsi

  $log = Join-Path $logs 'downgrade.log'
  $code = Invoke-Msiexec @('/i', "`"$Msi`"") $log
  if ($code -eq 0 -or $code -eq 3010) { throw 'installing the older MSI over the newer one succeeded (downgrade not blocked)' }
  Write-Host "downgrade refused as expected (exit code $code)"
  Assert-Installed $upgradeVersion
}

# ---- 3. uninstall -------------------------------------------------------------------------
$log = Join-Path $logs 'uninstall.log'
Assert-Ok (Invoke-Msiexec @('/x', "`"$installed`"") $log) 'uninstall' $log
foreach ($p in $exe, $startLnk, $desktopLnk) {
  if (Test-Path $p) { throw "still present after uninstall: $p" }
}
foreach ($name in 'StartMenuShortcut', 'DesktopShortcut') {
  if ((Test-Path $regKey) -and (Get-ItemProperty $regKey).PSObject.Properties[$name]) {
    throw "registry value still present after uninstall: $regKey\$name"
  }
}
if (Test-Path $dir) { throw "install folder still present after uninstall: $dir" }
if (Get-ArpEntries) { throw 'Add/Remove Programs entry still present after uninstall' }
Write-Host 'MSI smoke test passed: install, upgrade, downgrade refused, uninstall'
