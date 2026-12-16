# Build a release binary and package it as an installer (Inno Setup).
#
#   scripts/package-windows.ps1
#
# Output (in dist/): topa-<version>-windows-x64-setup.exe and its .sha256.
# Needs Inno Setup 6 (iscc.exe on PATH or in its default install folder).
$ErrorActionPreference = 'Stop'
Set-Location (Join-Path $PSScriptRoot '..')

$version = (Select-String -Path Cargo.toml -Pattern '^version\s*=\s*"([^"]+)"' |
    Select-Object -First 1).Matches[0].Groups[1].Value
$name = "topa-$version-windows-x64-setup"

$iscc = (Get-Command iscc -ErrorAction SilentlyContinue).Source
if (-not $iscc) {
    $iscc = @("${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe", "$env:ProgramFiles\Inno Setup 6\ISCC.exe") |
        Where-Object { Test-Path $_ } | Select-Object -First 1
}
if (-not $iscc) { throw 'Inno Setup 6 was not found' }

cargo build --release -p topa-app
if ($LASTEXITCODE -ne 0) { throw 'cargo build failed' }

Remove-Item -Recurse -Force dist -ErrorAction SilentlyContinue
& $iscc "/DAppVersion=$version" scripts/windows/topa.iss
if ($LASTEXITCODE -ne 0) { throw 'iscc failed' }

$hash = (Get-FileHash "dist/$name.exe" -Algorithm SHA256).Hash.ToLower()
"$hash  $name.exe" | Set-Content -Encoding ascii "dist/$name.exe.sha256"
Write-Host "Created dist/$name.exe"
Write-Host "$hash  $name.exe"
