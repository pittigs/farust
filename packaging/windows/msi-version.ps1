<#
  Phase 167: maps a Cargo (SemVer) version to an MSI ProductVersion.

    pwsh packaging/windows/msi-version.ps1 1.2.3-rc.1   # -> 1.2.3

  MSI versions are three numeric fields: major <= 255, minor <= 255, build <= 65535 (a fourth
  field is ignored by upgrades, so it is not used). Pre-release (`-rc.1`) and build-metadata
  (`+abc`) suffixes are dropped: 1.0.0-rc.1, 1.0.0-rc.2 and 1.0.0 all become MSI 1.0.0, and the
  installer's MajorUpgrade allows same-version upgrades so each replaces the one before it.
  The full Cargo version stays in the MSI file name and its summary description.
#>
param([Parameter(Mandatory = $true)][string]$CargoVersion)
$ErrorActionPreference = 'Stop'

$m = [regex]::Match($CargoVersion, '^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(-[0-9A-Za-z.-]+)?(\+[0-9A-Za-z.-]+)?$')
if (-not $m.Success) { throw "not a SemVer version: '$CargoVersion'" }
$major = [long]$m.Groups[1].Value
$minor = [long]$m.Groups[2].Value
$patch = [long]$m.Groups[3].Value
if ($major -gt 255 -or $minor -gt 255 -or $patch -gt 65535) {
  throw "'$CargoVersion' does not fit an MSI version (major and minor <= 255, patch <= 65535)"
}
"$major.$minor.$patch"
