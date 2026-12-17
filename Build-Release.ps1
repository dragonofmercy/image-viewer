#Requires -Version 7.3
<#
.SYNOPSIS
    Build and pack ImageViewer as a Velopack release.

.DESCRIPTION
    Cleans previous output, runs cargo build --release, stages the exe and the
    native DLLs in publish\, then runs vpk pack to produce Setup.exe, the portable
    zip, a standalone zip without the Velopack stub and the .nupkg inside the Releases\ folder.

    The package version is read from [workspace.package] version in Cargo.toml,
    so it stays in sync with the binary. Bump it before running this script.

    Run this from anywhere - the script resolves its own location.

    It then builds the NSIS setup (installer\ImageViewer.nsi) as
    ImageViewer-<version>-setup.exe, signs it with minisign (.sig beside it) and
    writes latest.json, the feed read by the in-app updater.

    Requires:
      - the Velopack CLI (vpk): dotnet tool install -g vpk --version 1.2.161
      - NSIS 3 (makensis): winget install NSIS.NSIS
      - the minisign CLI 2.x: winget install jedisct1.minisign
      - the private key ..\keys\updater.key (project root, outside the repo, no password)

    The script never tags, pushes, nor creates a GitHub release.

.EXAMPLE
    .\Build-Release.ps1
#>

[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'

Push-Location $PSScriptRoot

try {
    $cargoToml = Get-Content -Raw -LiteralPath 'Cargo.toml'
    if ($cargoToml -notmatch '(?ms)^\[workspace\.package\]\s*$(?:(?!^\[).)*?^version\s*=\s*"([^"]+)"') {
        throw 'Could not read [workspace.package] version from Cargo.toml'
    }
    $Version = $Matches[1]
    Write-Host "Version (from Cargo.toml): $Version" -ForegroundColor Cyan

    if (-not (Get-Command vpk -ErrorAction SilentlyContinue)) {
        throw 'vpk not found on PATH. Install it with: dotnet tool install -g vpk --version 1.2.161'
    }

    # The app pins velopack = "=1.2.161". vpk has no --version: the help banner reads "Velopack CLI 1.2.161, ...".
    $vpkVersion = if ((vpk -h | Out-String) -match 'Velopack CLI ([\d.]+\d)') { $Matches[1] } else { 'unknown' }
    if ($vpkVersion -ne '1.2.161') {
        throw "vpk $vpkVersion found, 1.2.161 required. Run: dotnet tool update -g vpk --version 1.2.161"
    }

    Write-Host '==> Cleaning publish\ and Releases\' -ForegroundColor Yellow
    foreach ($dir in 'publish', 'Releases') {
        if (Test-Path $dir) { Remove-Item -Recurse -Force $dir }
    }

    Write-Host '==> cargo build --release' -ForegroundColor Yellow
    cargo build --release
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed (exit $LASTEXITCODE)" }

    Write-Host '==> Staging publish\' -ForegroundColor Yellow
    New-Item -ItemType Directory -Path 'publish' | Out-Null
    Copy-Item 'target\release\ImageViewer.exe' 'publish\'
    Copy-Item 'native\*.dll' 'publish\'
    foreach ($dll in 'libheif.dll', 'jxl.dll', 'jxl_threads.dll', 'jxl_cms.dll', 'brotlicommon.dll', 'brotlidec.dll', 'brotlienc.dll') { if (-not (Test-Path "publish\$dll")) { throw "$dll is missing from publish\" } }

    Write-Host "==> vpk pack $Version" -ForegroundColor Yellow
    vpk pack `
        --packId Dragon.ImageViewer `
        --packTitle "Image Viewer" `
        --packAuthors "DragonOfMercy" `
        --packVersion $Version `
        --packDir publish `
        --mainExe ImageViewer.exe `
        --icon app\assets\ImageViewer.ico `
        --shortcuts StartMenuRoot `
        --delta None `
        --aumid velopack.Dragon.ImageViewer
    if ($LASTEXITCODE -ne 0) { throw "vpk pack failed (exit $LASTEXITCODE)" }

    # Loose copy without the Velopack stub, which Defender flags on reputation (issue #7); it runs without updates.
    Write-Host '==> Standalone zip' -ForegroundColor Yellow
    Compress-Archive -Path 'publish\*' -DestinationPath 'Releases\Dragon.ImageViewer-win-Standalone.zip'

    $makensis = (Get-Command makensis -ErrorAction SilentlyContinue)?.Source
    if (-not $makensis) { $makensis = "${env:ProgramFiles(x86)}\NSIS\makensis.exe" }
    if (-not (Test-Path $makensis)) { throw 'makensis not found. Install it with: winget install NSIS.NSIS' }
    $minisign = (Get-Command minisign -ErrorAction SilentlyContinue)?.Source
    if (-not $minisign) { $minisign = "$env:LOCALAPPDATA\Microsoft\WinGet\Links\minisign.exe" }
    if (-not (Test-Path $minisign)) { throw 'minisign not found. Install it with: winget install jedisct1.minisign' }
    $keyPath = Join-Path (Split-Path $PSScriptRoot -Parent) 'keys\updater.key'
    if (-not (Test-Path $keyPath)) { throw "Signing key not found: $keyPath" }

    # makensis runs from the script folder, so SRCDIR and OUTFILE must be absolute.
    Write-Host "==> NSIS setup $Version" -ForegroundColor Yellow
    $setup = Join-Path $PSScriptRoot "Releases\ImageViewer-$Version-setup.exe"
    & $makensis /WX "/DVERSION=$Version" "/DSRCDIR=$(Join-Path $PSScriptRoot 'publish')" "/DOUTFILE=$setup" (Join-Path $PSScriptRoot 'installer\ImageViewer.nsi')
    if ($LASTEXITCODE -ne 0) { throw "makensis failed (exit $LASTEXITCODE)" }

    # Explicit -x: minisign 2.x defaults to .minisig. The key has no password.
    Write-Host '==> Signing the setup' -ForegroundColor Yellow
    & $minisign -S -s $keyPath -x "$setup.sig" -m $setup
    if ($LASTEXITCODE -ne 0) { throw "minisign failed (exit $LASTEXITCODE)" }

    Write-Host '==> latest.json' -ForegroundColor Yellow
    $sigText = [IO.File]::ReadAllText("$setup.sig")
    $latest = [ordered]@{
        version   = $Version
        pub_date  = [DateTime]::UtcNow.ToString('yyyy-MM-ddTHH:mm:ssZ')
        platforms = [ordered]@{
            'windows-x86_64' = [ordered]@{
                signature = [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes($sigText))
                url       = "https://github.com/dragonofmercy/image-viewer/releases/download/v$Version/ImageViewer-$Version-setup.exe"
            }
        }
    }
    $json = ($latest | ConvertTo-Json -Depth 5) -replace "`r`n", "`n"
    [IO.File]::WriteAllText((Join-Path $PSScriptRoot 'Releases\latest.json'), $json + "`n", [Text.UTF8Encoding]::new($false))

    # On failure the throw above skips this, so publish\ stays in place for inspection.
    Write-Host '==> Cleaning publish\ (pack succeeded)' -ForegroundColor Yellow
    if (Test-Path 'publish') { Remove-Item -Recurse -Force 'publish' }

    Write-Host ''
    Write-Host '==> Done. Artifacts in Releases\:' -ForegroundColor Green
    Get-ChildItem Releases | Format-Table Name, @{Name = 'Size'; Expression = { '{0:N1} MB' -f ($_.Length / 1MB) }} -AutoSize
}
finally {
    Pop-Location
}
