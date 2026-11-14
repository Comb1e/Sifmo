$ErrorActionPreference = 'Stop'
$projectRoot = Split-Path -Parent $PSScriptRoot
Push-Location $projectRoot
try {
    cargo build --release --locked
    if ($LASTEXITCODE -ne 0) { throw 'Calendar build failed' }
    New-Item -ItemType Directory -Path (Join-Path $projectRoot 'dist') -Force | Out-Null
    Copy-Item -LiteralPath (Join-Path $projectRoot 'target\release\calendar.exe') -Destination (Join-Path $projectRoot 'dist\Calendar.exe')
    python (Join-Path $PSScriptRoot 'prepare_connectors.py')
    if ($LASTEXITCODE -ne 0) { throw 'Connector build failed' }
    foreach ($document in @('README.md', 'AGENTS.md', 'LICENSE')) { Copy-Item -LiteralPath (Join-Path $projectRoot $document) -Destination (Join-Path $projectRoot "dist\$document") }
    New-Item -ItemType Directory -Path (Join-Path $projectRoot 'dist\docs') -Force | Out-Null
    Copy-Item -LiteralPath (Join-Path $projectRoot 'docs\references.md') -Destination (Join-Path $projectRoot 'dist\docs\references.md')
    New-Item -ItemType Directory -Path (Join-Path $projectRoot 'dist\config') -Force | Out-Null
    Get-ChildItem -LiteralPath (Join-Path $projectRoot 'config') -File | ForEach-Object { Copy-Item -LiteralPath $_.FullName -Destination (Join-Path $projectRoot "dist\config\$($_.Name)") -Force }
    Get-ChildItem -LiteralPath (Join-Path $projectRoot 'dist') -File -Recurse | Where-Object { $_.Name -ne 'SHA256SUMS.txt' } | Get-FileHash -Algorithm SHA256 | ForEach-Object { "$($_.Hash.ToLower())  $([IO.Path]::GetRelativePath((Join-Path $projectRoot 'dist'), $_.Path))" } | Set-Content -LiteralPath (Join-Path $projectRoot 'dist\SHA256SUMS.txt')
} finally { Pop-Location }
