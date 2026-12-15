# Builds FLMP.exe + portable FLMP-windows-x64.zip for Windows 11 with the embedded
# FlowLink MultiPlayer icon (`flmp.ico`) and SHA-256-verified Windows MIDI Services runtime.
# Usage (run from repo root in PowerShell on Windows 11):
#   .\packaging\windows\build_windows.ps1

$ErrorActionPreference = "Stop"

$ExpectedDllSha256 = "3fffebb5809c2621c27d21acea5f778e5a691850189d8750ad5cfbe218a24d94"
$ExpectedPriSha256 = "d04a030d84c77c6be8c0f2018a6d70fcd142ab5c940644b74223523f975da9fa"

$RepoRoot = Resolve-Path (Join-Path $PSScriptRoot "..\..")
Push-Location $RepoRoot
try {
    Write-Host "Building native release binary (FLMP - FlowLink MultiPlayer)..."
    cargo build --release --locked --bin flmp
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build failed with exit code $LASTEXITCODE"
    }

    $DistDir = Join-Path $RepoRoot "dist\windows"
    $BundleDir = Join-Path $DistDir "FLMP"
    if (Test-Path $BundleDir) {
        Remove-Item -Recurse -Force $BundleDir
    }
    New-Item -ItemType Directory -Force -Path $BundleDir | Out-Null

    $ReleaseDir = Join-Path $RepoRoot "target\release"
    $DllPath = Join-Path $ReleaseDir "Windows.Devices.Midi2.dll"
    $PriPath = Join-Path $ReleaseDir "Windows.Devices.Midi2.pri"
    if (-not (Test-Path -LiteralPath $DllPath)) {
        $CachedDll = Get-ChildItem -Path (Join-Path $ReleaseDir "build\flmp-midi-*\out\Windows.Devices.Midi2.dll") -ErrorAction SilentlyContinue | Select-Object -First 1
        if ($null -ne $CachedDll) { $DllPath = $CachedDll.FullName }
    }
    if (-not (Test-Path -LiteralPath $PriPath)) {
        $CachedPri = Get-ChildItem -Path (Join-Path $ReleaseDir "build\flmp-midi-*\out\Windows.Devices.Midi2.pri") -ErrorAction SilentlyContinue | Select-Object -First 1
        if ($null -ne $CachedPri) { $PriPath = $CachedPri.FullName }
    }

    $ActualDllSha = (Get-FileHash -Algorithm SHA256 -LiteralPath $DllPath).Hash.ToLowerInvariant()
    if ($ActualDllSha -ne $ExpectedDllSha256) {
        throw "Windows.Devices.Midi2.dll SHA-256 mismatch (expected $ExpectedDllSha256, got $ActualDllSha)"
    }
    $ActualPriSha = (Get-FileHash -Algorithm SHA256 -LiteralPath $PriPath).Hash.ToLowerInvariant()
    if ($ActualPriSha -ne $ExpectedPriSha256) {
        throw "Windows.Devices.Midi2.pri SHA-256 mismatch (expected $ExpectedPriSha256, got $ActualPriSha)"
    }

    Copy-Item -Force -LiteralPath (Join-Path $ReleaseDir "flmp.exe") -Destination (Join-Path $BundleDir "FLMP.exe")
    Copy-Item -Force -LiteralPath $DllPath -Destination $BundleDir
    Copy-Item -Force -LiteralPath $PriPath -Destination $BundleDir

    foreach ($Doc in @("LICENSE-MIT", "LICENSE-APACHE", "THIRD_PARTY_NOTICES.md")) {
        $DocPath = Join-Path $RepoRoot $Doc
        if (Test-Path -LiteralPath $DocPath) {
            Copy-Item -Force -LiteralPath $DocPath -Destination $BundleDir
        }
    }

    $CargoToml = Get-Content -LiteralPath (Join-Path $RepoRoot "Cargo.toml") -Raw
    $VerMatch = [regex]::Match($CargoToml, '(?m)^version\s*=\s*"([^"]+)"')
    if (-not $VerMatch.Success) {
        throw "Could not read workspace version from Cargo.toml"
    }
    $PkgVersion = $VerMatch.Groups[1].Value

    $ZipName = "FLMP-v$PkgVersion-windows-x64.zip"
    $ZipPath = Join-Path $DistDir $ZipName
    if (Test-Path -LiteralPath $ZipPath) {
        Remove-Item -Force -LiteralPath $ZipPath
    }
    Compress-Archive -LiteralPath $BundleDir -DestinationPath $ZipPath -Force

    $ZipSha = (Get-FileHash -Algorithm SHA256 -LiteralPath $ZipPath).Hash.ToLowerInvariant()
    Set-Content -NoNewline -Encoding ascii -LiteralPath "$ZipPath.sha256" -Value "$ZipSha  $ZipName`n"

    Write-Host "Built: $ZipPath (v$PkgVersion, SHA-256: $ZipSha)"
} finally {
    Pop-Location
}
