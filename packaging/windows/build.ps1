#Requires -Version 5.1
[CmdletBinding(DefaultParameterSetName = 'Signed')]
param(
    [string]$WixPath = 'wix.exe',
    [Parameter(ParameterSetName = 'Signed')]
    [string]$SignToolPath = 'signtool.exe',
    [Parameter(Mandatory, ParameterSetName = 'Signed')]
    [ValidatePattern('^[a-fA-F0-9]{40}$')]
    [string]$CertificateThumbprint,
    [Parameter(Mandatory, ParameterSetName = 'Signed')]
    [ValidatePattern('^https?://')]
    [string]$TimestampUrl,
    [Parameter(Mandatory, ParameterSetName = 'Preview')]
    [switch]$UnsignedPreview
)

$ErrorActionPreference = 'Stop'
$target = 'x86_64-pc-windows-msvc'
$root = (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path
$targetDir = Join-Path $root 'target'
$license = Join-Path $root 'LICENSE'
$notice = Join-Path $root 'NOTICE'
foreach ($file in @($license, $notice)) {
    if (!(Test-Path -LiteralPath $file -PathType Leaf)) {
        throw "Required distribution notice missing: $file"
    }
}
$wix = (Get-Command $WixPath -CommandType Application).Source
if (!$UnsignedPreview) {
    $signtool = (Get-Command $SignToolPath -CommandType Application).Source
}

function Invoke-Checked([string]$Program, [string[]]$Arguments) {
    & $Program @Arguments
    if ($LASTEXITCODE -ne 0) {
        throw "$Program failed with exit code $LASTEXITCODE."
    }
}

function Sign-Artifact([string]$Path) {
    if (!$UnsignedPreview) {
        Invoke-Checked $signtool @('sign', '/sha1', $CertificateThumbprint, '/fd', 'SHA256',
            '/tr', $TimestampUrl, '/td', 'SHA256', $Path)
        Invoke-Checked $signtool @('verify', '/pa', '/tw', $Path)
    }
}

Push-Location $root
$previousFlags = $env:RUSTFLAGS
$previousEncodedFlags = $env:CARGO_ENCODED_RUSTFLAGS
try {
    $metadata = Invoke-Checked cargo @('metadata', '--locked', '--no-deps', '--format-version', '1') |
        ConvertFrom-Json
    $version = ($metadata.packages | Where-Object name -eq 'flint-cli').version
    if ($version -notmatch '^\d+\.\d+\.\d+$') {
        throw 'The Flint CLI needs a three-part MSI-compatible version.'
    }

    $env:CARGO_ENCODED_RUSTFLAGS = $null
    $env:RUSTFLAGS = '-C target-feature=+crt-static'
    Invoke-Checked cargo @('build', '--locked', '--release', '--target', $target,
        '--target-dir', $targetDir, '-p', 'flint-cli')
} finally {
    $env:RUSTFLAGS = $previousFlags
    $env:CARGO_ENCODED_RUSTFLAGS = $previousEncodedFlags
    Pop-Location
}

$id = [guid]::NewGuid().ToString('N')
$releaseRoot = Join-Path $targetDir 'windows-release'
$stage = Join-Path $releaseRoot "staging-$id"
$packages = Join-Path $stage 'packages'
New-Item -ItemType Directory -Path $packages -Force | Out-Null

$payload = Join-Path $stage 'flint.exe'
Copy-Item -LiteralPath (Join-Path $targetDir "$target/release/flint-cli.exe") -Destination $payload
Sign-Artifact $payload
Invoke-Checked $payload @('version')

$name = "flint-$version-windows-x64"
if ($UnsignedPreview) { $name += '-unsigned-preview' }
$msi = Join-Path $packages "$name.msi"
$zip = Join-Path $packages "$name.zip"
Invoke-Checked $wix @('build', '-arch', 'x64', '-d', "Version=$version", '-d', "Payload=$payload",
    '-d', "License=$license", '-d', "Notice=$notice",
    '-pdbtype', 'none', (Join-Path $PSScriptRoot 'flint.wxs'), '-o', $msi)
Sign-Artifact $msi
Compress-Archive -LiteralPath @($payload, $license, $notice) -DestinationPath $zip
Get-FileHash -LiteralPath @($msi, $zip) -Algorithm SHA256 | ForEach-Object {
    "$($_.Hash.ToLowerInvariant())  $([IO.Path]::GetFileName($_.Path))"
} | Set-Content -LiteralPath (Join-Path $packages 'SHA256SUMS.txt') -Encoding ascii

$output = Join-Path $releaseRoot "$name-$id"
Move-Item -LiteralPath $packages -Destination $output
Remove-Item -LiteralPath $payload
Remove-Item -LiteralPath $stage
Write-Output $output
