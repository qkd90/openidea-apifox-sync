#requires -Version 5.1
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true, Position = 0)]
    [ValidatePattern('^v?(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$')]
    [string] $Version,
    [Alias('WhatIf')][switch] $DryRun
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false
$drive = [IO.Path]::GetPathRoot($PSScriptRoot)
$candidates = @(
    $env:OPENIDEA_PYTHON
    (Get-Command python -CommandType Application -ErrorAction SilentlyContinue |
        Where-Object Source -NotMatch 'Microsoft[\\/]WindowsApps[\\/]' | Select-Object -ExpandProperty Source)
    (Join-Path $drive 'anaconda\python.exe')
)
$python = $null
foreach ($candidate in $candidates) {
    if (!$candidate -or !(Test-Path -LiteralPath $candidate -PathType Leaf)) { continue }
    & $candidate -I -B -c "import sys,importlib.util as u; sys.exit(0 if sys.version_info >= (3,10) and (u.find_spec('tomllib') or u.find_spec('tomli')) else 1)" 2>$null
    if ($LASTEXITCODE -eq 0) { $python = $candidate; break }
}
if (!$python) { throw 'Set OPENIDEA_PYTHON to Python 3.11+ (or 3.10 with tomli).' }

$releaseArgs = @((Join-Path $PSScriptRoot '.github/release.py'), $Version)
if ($DryRun) { $releaseArgs += '--dry-run' }
& $python -I -B -X utf8 @releaseArgs
if ($LASTEXITCODE -ne 0) { throw "Release stopped (exit $LASTEXITCODE)." }
