# The released v0.4.0 updates itself to a published build over the network:
# its own updater unpacks the new installer, and its own first program starts
# what it unpacked. A person does this from the old dashboard or command line.
# It changes the signed-in Windows account, so it runs only on GitHub's
# throwaway PCs. An old node takes only https addresses, so this needs a
# release, not the installers of a run.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$ReleaseDir,
    [Parameter(Mandatory)][string]$OldDir,
    [Parameter(Mandatory)][string]$Tag
)
. (Join-Path $PSScriptRoot 'new-pc-common.ps1')
$new = Join-Path $release 'eefn-installer.exe'
$release = (Resolve-Path -LiteralPath $OldDir).Path
function Ask-Coordinator([string[]]$Command) {
    Push-Location $places.eef
    try { $said = & (Join-Path $places.eef 'eef.exe') --config config/default_identity.yaml --json @Command } finally { Pop-Location }
    Write-Host "eef $($Command[0..1] -join ' '): $($said | Out-String)"
    if ($LASTEXITCODE) { throw "eef $Command ended with $LASTEXITCODE" }
    $said | Out-String | ConvertFrom-Json
}
function Ask-Node([string[]]$Command) {
    Push-Location $places.eefn
    try { $said = & (Join-Path $places.eefn 'eefn.exe') --config config.json --json @Command } finally { Pop-Location }
    if ($LASTEXITCODE) { throw "eefn $Command ended with ${LASTEXITCODE}: $said" }
    $said | Out-String | ConvertFrom-Json
}
try {
    $identity = Join-Path $env:RUNNER_TEMP 'new-bundle'
    & node (Join-Path $PSScriptRoot 'extract-installer-payload.mjs') $new $identity (Get-FileHash -LiteralPath $new -Algorithm SHA256).Hash.ToLowerInvariant() | Out-Host
    $version = (Get-Content -Raw -LiteralPath (Join-Path $identity 'bundle.json') | ConvertFrom-Json).version
    Install 'eef-installer.exe'
    Wait-Until 'the old coordinator answers' { (Status 51334).world } | Out-Null
    Install 'eefn-installer.exe'
    $first = Wait-Until 'the old node joined' { Joined }
    foreach ($feature in 'remote-updates', 'remote-management', 'wake-on-lan') { Ask-Node @('permissions', 'allow', $feature) | Out-Null }
    # It takes changed permissions only when it starts again.
    Get-Process eefn | Stop-Process -Force
    Wait-Until 'the old node is gone' { -not (Joined) } | Out-Null
    Start-Process -FilePath (Join-Path $places.eefn 'eefn.exe') -ArgumentList '--config', 'config.json' -WorkingDirectory $places.eefn -WindowStyle Hidden
    Wait-Until 'and back' { Joined } | Out-Null
    $applied = Ask-Coordinator @('node', 'update', '--node', $first.node_id, '--version', $version, '--url',
        "https://github.com/$env:GITHUB_REPOSITORY/releases/download/$Tag/eefn-installer.exe", '--sha256',
        (Get-FileHash -LiteralPath $new -Algorithm SHA256).Hash.ToLowerInvariant(), '--size-bytes', (Get-Item -LiteralPath $new).Length, '--allow-prerelease')
    Check "the old node took $version" $applied.success
    Check 'and chose it' ((Get-Content -Raw -LiteralPath (Join-Path $places.eefn 'current.txt')).Trim() -eq $version)
    $before = @(Get-Process eefn).Id
    Ask-Coordinator @('node', 'restart', '--node', $first.node_id, '--wait-seconds', '60') | Out-Null
    Wait-Until 'the new version runs' { Get-Process eefn | Where-Object { $_.Id -notin $before -and $_.Path -like "*\versions\$version\*" } } | Out-Null
    $again = Wait-Until 'it is connected to the old coordinator' { Joined }
    Check 'as the same node' ($again.node_id -eq $first.node_id -and $again.name -eq $first.name)
    $config = Get-Content -Raw -LiteralPath (Join-Path $places.eefn 'config.json') | ConvertFrom-Json
    Check 'with its setting' $config.permissions.wake_on_lan.enabled
    Check 'its new page answers' ((Invoke-WebRequest -Uri 'http://127.0.0.1:51336/' -UseBasicParsing).Content -match 'id="shell"')
    Check 'the models engine came along' (Get-ChildItem -Path (Join-Path $places.eefn "versions\$version") -Recurse -Filter 'llama-server.exe')

    # Then the coordinator, with its new installer over the old one.
    $release = Split-Path -Parent $new
    Install 'eef-installer.exe' -Close
    Wait-Until 'the new coordinator answers' { (Get-ItemProperty -LiteralPath "$apps\eef").DisplayVersion -and (Status 51334).world } | Out-Null
    $last = Wait-Until 'the node is connected to it' { Joined }
    Check 'still as the same node' ($last.node_id -eq $first.node_id -and @((Status 51334).world.devices).Count -eq 1)
    Write-Host 'v0.4.0 updates itself to this: passed'
} catch {
    Show-What-Is-Left
    throw
}
