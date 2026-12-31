# What a person does who has had the released v0.4.0 all along: both programs
# run and know each other, a setting was changed, then the new installers run
# over them. The node must stay the same one, with its settings, and nothing
# old may keep running or stay behind.
# It changes the signed-in Windows account, so it runs only on GitHub's
# throwaway PCs. The released installers are the ones test-mixed-versions pins.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$ReleaseDir,
    [Parameter(Mandatory)][string]$OldDir
)
. (Join-Path $PSScriptRoot 'new-pc-common.ps1')
$old = (Resolve-Path -LiteralPath $OldDir).Path
$pinned = @{
    'eef-installer.exe' = '8ef03e55cd15ea68f23e85c69e83b9ec6599f8188bc5c16726988abc62e64a5b'
    'eefn-installer.exe' = '024b8791f81a7a189bd93804bbe6330576675538708aad3f1fc436de194363d0'
}
$startup = Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs\Startup'
function Node([string]$Command) {
    Push-Location $places.eefn
    try { $said = & (Join-Path $places.eefn 'eefn.exe') --config config.json --json @($Command -split ' ') } finally { Pop-Location }
    if ($LASTEXITCODE) { throw "eefn $Command ended with ${LASTEXITCODE}: $said" }
    $said | Out-String | ConvertFrom-Json
}
function Version([string]$Name) { (& (Join-Path $places[$Name] "$Name.exe") --version | Out-String).Trim() }
function Show-Entries([string]$When) {
    Write-Host "Start menu and sign-in, ${When}:"
    Get-ChildItem -Path (Split-Path -Parent $menu) -Recurse -File | Where-Object Name -Match 'eef' | ForEach-Object { Write-Host "  $($_.FullName.Substring($env:APPDATA.Length))" }
}

try {
    foreach ($file in $pinned.Keys) {
        Check "$file is the released one" ((Get-FileHash -LiteralPath (Join-Path $old $file) -Algorithm SHA256).Hash -eq $pinned[$file])
    }
    $new = $release
    $release = $old
    Install 'eef-installer.exe'
    Wait-Until 'the old coordinator answers' { (Status 51334).world } | Out-Null
    Install 'eefn-installer.exe'
    $first = Wait-Until 'the old node joined' { Joined }
    foreach ($name in 'eef', 'eefn') { Check "$name is 0.4.0" ((Version $name) -match '0\.4\.0$') }
    Node 'permissions allow wake-on-lan' | Out-Null
    $before = Get-Content -Raw -LiteralPath (Join-Path $places.eefn 'config.json') | ConvertFrom-Json
    Check 'its setting is saved' $before.permissions.wake_on_lan.enabled
    Set-Content -LiteralPath (Join-Path $places.eefn 'my own file.txt') -Value 'mine'
    $oldPrograms = @(Get-Process eef, eefn, eef-tray -ErrorAction SilentlyContinue)
    Write-Host "Old programs: $($oldPrograms.ProcessName -join ', ')"
    Show-Entries 'before'

    # Nothing is replaced under a running eef unless setup may close it.
    Check 'without --close it refuses' ((Invoke-Program (Join-Path $new 'eef-installer.exe') '--quiet --no-launch') -ne 0)
    Check 'and leaves the old one alone' ((Status 51334).world -and (Version 'eef') -match '0\.4\.0$')
    Remove-Item -LiteralPath $errors -ErrorAction SilentlyContinue

    # The coordinator first; the old node then talks to the new coordinator for
    # a while.
    $release = $new
    Install 'eef-installer.exe' -Close
    Wait-Until 'the new coordinator answers' { (Get-ItemProperty -LiteralPath "$apps\eef").DisplayVersion -and (Status 51334).world } | Out-Null
    $between = Wait-Until 'the old node is connected to the new coordinator' { Joined }
    Check 'as the same node' ($between.node_id -eq $first.node_id)
    Install 'eefn-installer.exe' -Update
    foreach ($name in 'eef', 'eefn') {
        Check "$name is new: $(Version $name)" ((Version $name) -notmatch '0\.4\.0$')
        Check "Windows lists $name" ((Get-ItemProperty -LiteralPath "$apps\$name").DisplayVersion)
    }
    Wait-Until 'nothing old runs any more' { -not (Get-Process -Id $oldPrograms.Id -ErrorAction SilentlyContinue | Where-Object ProcessName -Like 'eef*') } | Out-Null
    $again = Wait-Until 'the new node is connected' { Joined }
    Check 'it is still the same node' ($again.node_id -eq $first.node_id -and @((Status 51334).world.devices).Count -eq 1)
    Check 'with its name' ($again.name -eq $first.name)
    $after = Get-Content -Raw -LiteralPath (Join-Path $places.eefn 'config.json') | ConvertFrom-Json
    Check 'and its setting' $after.permissions.wake_on_lan.enabled
    Check 'other files are still there' (Test-Path -LiteralPath (Join-Path $places.eefn 'my own file.txt'))
    Wait-Until 'its pages answer' { (Invoke-RestMethod -Uri 'http://127.0.0.1:51334/this-node/api/ui').role -eq 'device' } | Out-Null
    # The same for the coordinator: closed for an update, it comes back by itself.
    $running = (Get-Process eef).Id
    Install 'eef-installer.exe' -Update
    Wait-Until 'the updated coordinator runs again' { (Get-Process eef -ErrorAction SilentlyContinue | Where-Object Id -NotIn $running) -and (Status 51334).world } | Out-Null
    Wait-Until 'and the node is back' { Joined } | Out-Null
    Check-One-Place
    Show-Entries 'after'
    Check 'the Start menu has both, once' (@(Get-ChildItem -LiteralPath $menu -Filter '*.lnk').Count -eq 2)

    Uninstall 'eefn' -Everything
    Check 'only the other file is left' ((@(Get-ChildItem -LiteralPath $places.eefn -Force).Name -join ', ') -eq 'my own file.txt')
    Uninstall 'eef' -Everything
    Check 'the coordinator left nothing' (-not (Test-Path -LiteralPath $places.eef))
    Check 'the Start menu has nothing' (-not (Test-Path -LiteralPath $menu))
    Check 'nothing starts at sign-in' (-not (Get-ChildItem -Path $startup -Filter 'eef*'))
    Check 'nothing of eef runs' (-not (Get-Process eef, eefn, eef-tray, eef-connect -ErrorAction SilentlyContinue))
    Write-Host 'From v0.4.0 to this: passed'
} catch {
    Show-What-Is-Left
    throw
}
