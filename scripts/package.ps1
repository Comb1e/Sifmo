param([switch]$UseBuiltConnectors)
$ErrorActionPreference = 'Stop'
$projectRoot = Split-Path -Parent $PSScriptRoot
Push-Location $projectRoot
try {
    cargo build --release --locked
    if ($LASTEXITCODE -ne 0) { throw 'Sifmo build failed' }
    New-Item -ItemType Directory -Path (Join-Path $projectRoot 'dist') -Force | Out-Null
    Copy-Item -LiteralPath (Join-Path $projectRoot 'target\release\sifmo.exe') -Destination (Join-Path $projectRoot 'dist\sifmo.exe')
    # The package has one app executable after the Calendar -> Sifmo rename.
    $legacyExecutable = Join-Path $projectRoot 'dist\Calendar.exe'
    if (Test-Path -LiteralPath $legacyExecutable -PathType Leaf) {
        Remove-Item -LiteralPath $legacyExecutable
    }
    if ($UseBuiltConnectors) {
        $pins = Get-Content -LiteralPath (Join-Path $projectRoot 'config\connectors.lock.json') -Raw | ConvertFrom-Json
        foreach ($provider in @('qq', 'wechat')) {
            $pin = $pins.$provider
            $binary = Join-Path $projectRoot "dist\connectors\$($pin.binary)"
            $manifestPath = [IO.Path]::ChangeExtension($binary, 'manifest.json')
            $manifest = Get-Content -LiteralPath $manifestPath -Raw | ConvertFrom-Json
            if ($manifest.revision -ne $pin.revision -or $manifest.sha256 -ne (Get-FileHash -LiteralPath $binary -Algorithm SHA256).Hash.ToLower()) { throw "Unverified connector: $provider" }
        }
    } else {
        python (Join-Path $PSScriptRoot 'prepare_connectors.py')
        if ($LASTEXITCODE -ne 0) { throw 'Connector build failed' }
    }
    foreach ($document in @('README.md', 'AGENTS.md', 'LICENSE')) { Copy-Item -LiteralPath (Join-Path $projectRoot $document) -Destination (Join-Path $projectRoot "dist\$document") }
    New-Item -ItemType Directory -Path (Join-Path $projectRoot 'dist\docs') -Force | Out-Null
    Copy-Item -LiteralPath (Join-Path $projectRoot 'docs\references.md') -Destination (Join-Path $projectRoot 'dist\docs\references.md')
    New-Item -ItemType Directory -Path (Join-Path $projectRoot 'dist\config') -Force | Out-Null
    Get-ChildItem -LiteralPath (Join-Path $projectRoot 'config') -File | ForEach-Object { Copy-Item -LiteralPath $_.FullName -Destination (Join-Path $projectRoot "dist\config\$($_.Name)") -Force }
    $distribution = Join-Path $projectRoot 'dist'
    Get-ChildItem -LiteralPath $distribution -File -Recurse | Where-Object { $_.Name -ne 'SHA256SUMS.txt' } | Get-FileHash -Algorithm SHA256 | ForEach-Object { "$($_.Hash.ToLower())  $($_.Path.Substring($distribution.Length + 1))" } | Set-Content -LiteralPath (Join-Path $distribution 'SHA256SUMS.txt') -Encoding ASCII
} finally { Pop-Location }
