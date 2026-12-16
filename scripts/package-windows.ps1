# Build a release binary and package it as a zip.
#
#   scripts/package-windows.ps1
#
# Output (in dist/): topa-<version>-windows-x64.zip and its .sha256.
$ErrorActionPreference = 'Stop'
Set-Location (Join-Path $PSScriptRoot '..')

$version = (Select-String -Path Cargo.toml -Pattern '^version\s*=\s*"([^"]+)"' |
    Select-Object -First 1).Matches[0].Groups[1].Value
$name = "topa-$version-windows-x64"

cargo build --release -p topa-app
if ($LASTEXITCODE -ne 0) { throw 'cargo build failed' }

$stage = "dist/$name"
Remove-Item -Recurse -Force dist -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force $stage | Out-Null
Copy-Item target/release/topa.exe $stage
Copy-Item README.md, LICENSE-MIT, LICENSE-APACHE $stage

Compress-Archive -Path $stage -DestinationPath "dist/$name.zip"
Remove-Item -Recurse -Force $stage

$hash = (Get-FileHash "dist/$name.zip" -Algorithm SHA256).Hash.ToLower()
"$hash  $name.zip" | Set-Content -NoNewline -Encoding ascii "dist/$name.zip.sha256"
Write-Host "Created dist/$name.zip"
Write-Host "$hash  $name.zip"
