$ErrorActionPreference = 'Stop'
$repoRoot = Split-Path -Parent $MyInvocation.MyCommand.Path
$binDir = Join-Path $repoRoot 'bin'

Push-Location $repoRoot
try {
    & cargo build --release --locked --target x86_64-pc-windows-msvc
    if ($LASTEXITCODE -ne 0) { throw "GPUI Release build failed ($LASTEXITCODE)" }

    $appExe = Join-Path $repoRoot 'target\x86_64-pc-windows-msvc\release\telegram-checkin.exe'
    if (-not (Test-Path -LiteralPath $appExe)) { throw "Missing application: $appExe" }
    New-Item -ItemType Directory -Path $binDir -Force | Out-Null
    Copy-Item -LiteralPath $appExe -Destination (Join-Path $binDir 'telegram-checkin.exe') -Force
    Copy-Item -LiteralPath (Join-Path $repoRoot 'README.md') -Destination $binDir -Force
    $licenseDir = Join-Path $binDir 'licenses'
    New-Item -ItemType Directory -Path $licenseDir -Force | Out-Null
    Copy-Item -Path (Join-Path $repoRoot 'licenses\*') -Destination $licenseDir -Force
    Write-Host "GPUI application: $(Join-Path $binDir 'telegram-checkin.exe')"
}
finally {
    Pop-Location
}
