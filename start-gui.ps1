<#
.SYNOPSIS
    Builds what changed of the Rhipper Asm window and its engine, and starts the window.
.DESCRIPTION
    The window (ras-gui), the engine (ras) and the runtime of the ports it makes (ra_asm_port) are
    built side by side in target\suite, where the window looks for the others. A window that is
    open already stays open: the engine is brought up to date beside it, which its next Recompile
    uses.
.PARAMETER Restart
    Closes the open window first, so that a change to the window itself shows.
.PARAMETER NoBuild
    Starts what was built last.
.EXAMPLE
    .\start-gui.ps1 -Restart
#>
[CmdletBinding()]
param(
    [switch]$Restart,
    [switch]$NoBuild
)

$ErrorActionPreference = 'Stop'
$out = Join-Path $PSScriptRoot 'target\suite'
$gui = Join-Path $out 'ras-gui.exe'

function Get-Window {
    @(Get-Process ras-gui -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $gui })
}

$open = Get-Window
if ($open -and $Restart) {
    Write-Host 'Closing the open window...'
    foreach ($window in $open) {
        [void]$window.CloseMainWindow()
        if (-not $window.WaitForExit(10000)) {
            Write-Host 'The window did not close. Close it yourself and run this again.' -ForegroundColor Red
            exit 1
        }
    }
    $open = @()
}

if (-not $NoBuild) {
    $packages = @('-p', 'ra-asm-port', '-p', 'ras')
    # The program of an open window cannot be written over.
    if (-not $open) { $packages += @('-p', 'ras-gui') }
    Write-Host 'Building what changed...'
    Push-Location $PSScriptRoot
    try {
        cargo build --profile suite @packages
        $code = $LASTEXITCODE
    } finally {
        Pop-Location
    }
    if ($code -ne 0) {
        Write-Host 'The build failed, so nothing was started. -NoBuild starts the last one.' -ForegroundColor Red
        exit $code
    }
}

if ($open) {
    Write-Host 'The window is open already. -Restart closes it and starts the current one.' -ForegroundColor Yellow
    exit 0
}
if (-not (Test-Path $gui)) {
    Write-Host "There is no window at $gui yet. Run this without -NoBuild." -ForegroundColor Red
    exit 1
}
Start-Process -FilePath $gui -WorkingDirectory $PSScriptRoot
Write-Host 'Rhipper Asm is started.' -ForegroundColor Green
