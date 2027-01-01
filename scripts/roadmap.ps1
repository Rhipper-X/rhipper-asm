<#
.SYNOPSIS
  Which workstream's roadmap the agent walks: shows it, saves it, or puts another in its place.

.DESCRIPTION
  The roadmaps are kept under roadmaps\<name>\. The agent reads rhipper.md, rhipper.context.md and
  rhipper.toml in the root, so the live roadmap is a copy there, and the agent writes to that copy
  as cards move. `save` takes the copy back to its folder; `use` saves, then copies another in.

  .\scripts\roadmap.ps1                 # which is live, and whether its copy has changes to save
  .\scripts\roadmap.ps1 list            # every roadmap with its cards by state
  .\scripts\roadmap.ps1 save            # the root's rhipper.md back into roadmaps\<live>\
  .\scripts\roadmap.ps1 use psp         # save, then make roadmaps\psp the live one

  Stop the walk first (`rc walk --stop`, then its end line): a walk keeps writing to rhipper.md.
#>
param([string]$Command = 'status', [string]$Name)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$maps = Join-Path $root 'roadmaps'
$liveFile = Join-Path $maps 'LIVE'
$utf8 = New-Object System.Text.UTF8Encoding($false)

function Get-Live { if (Test-Path $liveFile) { (Get-Content $liveFile -TotalCount 1).Trim() } else { '' } }
function Get-Names { Get-ChildItem $maps -Directory | Where-Object { Test-Path (Join-Path $_.FullName 'rhipper.md') } | ForEach-Object Name }
function Test-Same($a, $b) {
    if (-not (Test-Path $a) -or -not (Test-Path $b)) { return $false }
    ((Get-Content $a -Raw) -replace "`r", '') -ceq ((Get-Content $b -Raw) -replace "`r", '')
}
function Get-States($file) {
    $states = @{}
    foreach ($m in [regex]::Matches((Get-Content $file -Raw -Encoding UTF8), '(?m)^\s*- \d+ \u2039(task|section)\u203a .*\[([a-z_]+)\]\s*$')) {
        $states[$m.Groups[2].Value] = 1 + [int]$states[$m.Groups[2].Value]
    }
    ($states.GetEnumerator() | Sort-Object Name | ForEach-Object { "$($_.Value) $($_.Name)" }) -join ', '
}
function Save-Live {
    $live = Get-Live
    if (-not $live) { return }
    $folder = Join-Path $maps $live
    if (-not (Test-Path $folder)) { throw "roadmaps\LIVE names '$live', which has no folder" }
    Copy-Item (Join-Path $root 'rhipper.md') (Join-Path $folder 'rhipper.md') -Force
    # Its own settings go back only where the workstream keeps some.
    if (Test-Path (Join-Path $folder 'rhipper.toml')) { Copy-Item (Join-Path $root 'rhipper.toml') (Join-Path $folder 'rhipper.toml') -Force }
    Write-Host "saved the live roadmap into roadmaps\$live"
}

switch ($Command) {
    'status' {
        $live = Get-Live
        if (-not $live) { Write-Host 'no roadmap is marked live (roadmaps\LIVE is missing): `use <name>` marks one'; break }
        $same = Test-Same (Join-Path $root 'rhipper.md') (Join-Path $maps "$live\rhipper.md")
        Write-Host "live: $live ($(Get-States (Join-Path $root 'rhipper.md')))"
        if (-not $same) { Write-Host 'the root copy differs from its folder: `save` takes it back' }
    }
    'list' {
        $live = Get-Live
        foreach ($name in Get-Names) {
            $mark = if ($name -eq $live) { '*' } else { ' ' }
            $file = if ($name -eq $live) { Join-Path $root 'rhipper.md' } else { Join-Path $maps "$name\rhipper.md" }
            Write-Host ("{0} {1,-14} {2}" -f $mark, $name, (Get-States $file))
        }
    }
    'save' { Save-Live }
    'use' {
        if (-not $Name -or -not (Test-Path (Join-Path $maps "$Name\rhipper.md"))) { throw "no roadmap '$Name'; there are: $((Get-Names) -join ', ')" }
        Save-Live
        $folder = Join-Path $maps $Name
        Copy-Item (Join-Path $folder 'rhipper.md') (Join-Path $root 'rhipper.md') -Force
        $settings = Join-Path $folder 'rhipper.toml'
        if (-not (Test-Path $settings)) { $settings = Join-Path $maps 'rhipper.toml' }
        if (Test-Path $settings) { Copy-Item $settings (Join-Path $root 'rhipper.toml') -Force }
        # What every worker reads, then what this workstream's workers read.
        $context = (Get-Content (Join-Path $maps 'context.md') -Raw -Encoding UTF8).TrimEnd()
        $own = Join-Path $folder 'context.md'
        if (Test-Path $own) { $context += "`n`n## The workstream`n`n" + (Get-Content $own -Raw -Encoding UTF8).Trim() }
        [System.IO.File]::WriteAllText((Join-Path $root 'rhipper.context.md'), $context + "`n", $utf8)
        [System.IO.File]::WriteAllText($liveFile, "$Name`n", $utf8)
        Write-Host "live: $Name. Run ``rc check`` before the walk."
    }
    default { throw "unknown command '$Command': status, list, save or use <name>" }
}
