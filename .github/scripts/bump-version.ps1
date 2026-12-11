param(
    [Parameter(Mandatory = $true)]
    [ValidateSet("patch", "minor", "major")]
    [string]$Bump,
    [Parameter(Mandatory = $true)]
    [string]$Repository,
    [string]$Date = (Get-Date).ToUniversalTime().ToString("yyyy-MM-dd")
)

$ErrorActionPreference = "Stop"

function Read-Text([string]$Path) {
    $bytes = [IO.File]::ReadAllBytes($Path)
    $bom = $bytes.Length -ge 3 -and $bytes[0] -eq 0xEF -and $bytes[1] -eq 0xBB -and $bytes[2] -eq 0xBF
    $text = [Text.UTF8Encoding]::new($false).GetString($bytes)
    if ($bom) { $text = $text.Substring(1) }
    [pscustomobject]@{ Text = $text; Bom = $bom }
}

function Write-Text([string]$Path, [string]$Text, [bool]$Bom) {
    [IO.File]::WriteAllText($Path, $Text, [Text.UTF8Encoding]::new($Bom))
}

function Set-Once([string]$Text, [string]$Pattern, [string]$Replacement, [string]$What) {
    $regex = [regex]::new($Pattern, "Multiline")
    if (-not $regex.IsMatch($Text)) { throw "Could not find the version in $What" }
    $regex.Replace($Text, $Replacement, 1)
}

$cargo = Read-Text "Cargo.toml"
$current = [regex]::Match($cargo.Text, '(?ms)^\[workspace\.package\].*?^version = "(\d+)\.(\d+)\.(\d+)"')
if (-not $current.Success) { throw "Cargo.toml has no plain x.y.z workspace version" }
$major = [int]$current.Groups[1].Value
$minor = [int]$current.Groups[2].Value
$patch = [int]$current.Groups[3].Value
$old = "$major.$minor.$patch"
switch ($Bump) {
    "major" { $major += 1; $minor = 0; $patch = 0 }
    "minor" { $minor += 1; $patch = 0 }
    "patch" { $patch += 1 }
}
$new = "$major.$minor.$patch"

$changelog = Read-Text "CHANGELOG.md"
$unreleased = [regex]::Match($changelog.Text, '(?ms)^## \[Unreleased\][^\n]*\n(.*?)(?=^## \[|\z)')
if (-not $unreleased.Success) { throw "CHANGELOG.md has no Unreleased section" }
if ([string]::IsNullOrWhiteSpace($unreleased.Groups[1].Value)) { throw "The Unreleased section of CHANGELOG.md is empty, so there is nothing to release" }
if ($changelog.Text -match "(?m)^## \[$([regex]::Escape($new))\]") { throw "CHANGELOG.md already has a $new section" }

$cargoText = Set-Once $cargo.Text '(\[workspace\.package\][\s\S]*?^version = ")[^"]+(")' "`${1}$new`${2}" "Cargo.toml"
Write-Text "Cargo.toml" $cargoText $cargo.Bom

$tauri = Read-Text "src-tauri/tauri.conf.json"
$tauriText = Set-Once $tauri.Text '^(\s*"version": ")[^"]+(")' "`${1}$new`${2}" "src-tauri/tauri.conf.json"
Write-Text "src-tauri/tauri.conf.json" $tauriText $tauri.Bom

$readme = Read-Text "README.md"
Write-Text "README.md" ($readme.Text.Replace($old, $new)) $readme.Bom

$nl = if ($changelog.Text.Contains("`r`n")) { "`r`n" } else { "`n" }
$changelogText = Set-Once $changelog.Text '^## \[Unreleased\][^\n]*\n' "## [Unreleased]$nl$nl## [$new] - $Date$nl" "CHANGELOG.md"
$link = "[$new]: https://github.com/$Repository/releases/tag/v$new"
$firstLink = [regex]::new('^\[\d+\.\d+\.\d+\]: ', "Multiline")
if ($firstLink.IsMatch($changelogText)) {
    $changelogText = $firstLink.Replace($changelogText, "$link$nl`$0", 1)
} else {
    $changelogText = $changelogText.TrimEnd() + "$nl$nl$link$nl"
}
Write-Text "CHANGELOG.md" $changelogText $changelog.Bom

Write-Output $new
