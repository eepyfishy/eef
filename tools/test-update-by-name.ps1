# An earlier early access release updates itself and its node to a published
# one with `eef update --version`, over the network as its owner would. It
# changes the signed-in Windows account, so it runs only on GitHub's throwaway
# PCs.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$OldDir,
    [Parameter(Mandatory)][string]$Version
)
$ReleaseDir = $OldDir
. (Join-Path $PSScriptRoot 'new-pc-common.ps1')
function Ask([string]$Program, [string[]]$Command, [switch]$Refused) {
    $config = @{ eef = 'config/default_identity.yaml'; eefn = 'config.json' }[$Program]
    # Windows PowerShell takes what a program says about an error for one of its own.
    $ErrorActionPreference = 'Continue'
    Push-Location $places[$Program]
    try { $said = & (Join-Path $places[$Program] "$Program.exe") --config $config --json @Command 2>&1 | Out-String } finally { Pop-Location }
    Write-Host "$Program $($Command -join ' '): $said"
    if ($Refused) { return $LASTEXITCODE -ne 0 }
    if ($LASTEXITCODE) { throw "$Program $Command ended with $LASTEXITCODE" }
    $said | ConvertFrom-Json
}
# Where what runs belongs to: eef runs a copy from one place, which says of what.
function Runs-From([string]$Program) {
    foreach ($process in Get-Process $Program -ErrorAction SilentlyContinue) {
        $from = Join-Path (Split-Path -Parent $process.Path) 'from.txt'
        if ($process.Path -notlike '*\module-programs\*') { $process.Path }
        elseif (Test-Path -LiteralPath $from) { Join-Path $places[$Program] (Get-Content -Raw -LiteralPath $from).Trim() }
    }
}
function Runs-New([string]$Program) { Runs-From $Program | Where-Object { $_ -like "*\versions\$Version\*" } }
try {
    Install 'eef-installer.exe'
    Wait-Until 'the coordinator answers' { (Status 51334).world } | Out-Null
    Install 'eefn-installer.exe'
    $first = Wait-Until 'the node joined' { Joined }
    Check 'a node nobody allowed is left alone' (Ask eef @('update', '--node', $first.name, '--version', $Version) -Refused)
    foreach ($feature in 'remote-updates', 'remote-management') { Ask eefn @('permissions', 'allow', $feature) | Out-Null }
    # It takes changed permissions only when it starts again.
    Get-Process eefn | Stop-Process -Force
    Wait-Until 'the node is gone' { -not (Joined) } | Out-Null
    Start-Process -FilePath (Join-Path $places.eefn 'eefn.exe') -ArgumentList '--config', 'config.json' -WorkingDirectory $places.eefn -WindowStyle Hidden
    Wait-Until 'and back' { Joined } | Out-Null

    Check 'a version that does not exist is refused' (Ask eef @('update', '--version', '99.0.0') -Refused)
    Check 'an older one too' (Ask eef @('update', '--version', '0.4.0') -Refused)
    $node = Ask eef @('update', '--node', $first.name, '--version', $Version)
    Check "the node took $Version" ($node.applied.new_version -eq $Version)
    # Before 0.5.0-alpha.75 a restart was a command of its own.
    if (-not $node.restart) { Ask eef @('node', 'restart', '--node', $first.node_id, '--wait-seconds', '60') | Out-Null }
    Wait-Until 'and runs it' { Runs-New eefn } | Out-Null
    $again = Wait-Until 'it is connected again' { Joined }
    Check 'as the same node' ($again.node_id -eq $first.node_id -and $again.name -eq $first.name)

    $own = Ask eef @('update', '--version', $Version)
    Check "the coordinator took $Version" ($own.applied.new_version -eq $Version)
    if (-not $own.restart) { Ask eef @('restart') | Out-Null }
    Wait-Until 'and runs it' { Runs-New eef } | Out-Null
    $last = Wait-Until 'the node is connected to it' { Joined }
    Check 'still as the same node' ($last.node_id -eq $first.node_id -and @((Status 51334).world.devices).Count -eq 1)
    Check 'the same version again is refused' (Ask eef @('update', '--version', $Version) -Refused)
    # And back to what the installer brought, then to the new one again. The
    # old one may not know the command yet, so the new one is asked.
    $before = (Get-Content -Raw -LiteralPath (Join-Path $places.eef 'bundle.json') | ConvertFrom-Json).version
    $back = Ask eef @('update', 'back')
    Check "back to $before" ($back.version -eq $before -and $back.restarted)
    Wait-Until 'and runs it' { (Runs-From eef | Where-Object { $_ -eq (Join-Path $places.eef 'eef.exe') }) -and -not (Runs-New eef) } | Out-Null
    $old = Wait-Until 'the node is connected to the earlier one' { Joined }
    Check 'as the same node there too' ($old.node_id -eq $first.node_id)
    $new = Join-Path $places.eef "versions\$Version\eef.exe"
    Push-Location $places.eef
    try { $said = & $new --config config/default_identity.yaml --json update back | Out-String } finally { Pop-Location }
    Check "and to $Version again" (($said | ConvertFrom-Json).version -eq $Version)
    Wait-Until 'which runs' { Runs-New eef } | Out-Null
    Wait-Until 'with its node' { Joined } | Out-Null
    # Only from this version on; an older one published for a trial has none.
    if (Test-Path -LiteralPath (Join-Path $places.eef 'module-programs\eef\from.txt')) { Check-One-Place }
    Write-Host "Updated by its name to ${Version}: passed"
    # The last command was meant to be refused.
    $global:LASTEXITCODE = 0
} catch {
    Show-What-Is-Left
    throw
}
