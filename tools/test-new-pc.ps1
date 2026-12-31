# What a person does on a PC that never had eef, with the real folders, Start
# menu and installed apps: install both, let them find each other, uninstall
# the node but keep its data, install it again, then remove everything.
# It changes the signed-in Windows account, so it runs only on GitHub's
# throwaway PCs.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$ReleaseDir,
    [string]$NodeInstaller = 'eefn-installer.exe',
    # A module that must come along with the node's installer, such as eve.
    [string]$ExpectModule
)
. (Join-Path $PSScriptRoot 'new-pc-common.ps1')
try {
    # A node alone answers at the address of the dashboard, and makes room for
    # a coordinator that comes later.
    Install $NodeInstaller
    Wait-Until 'a node alone answers at 51334' { (Invoke-RestMethod -Uri 'http://127.0.0.1:51334/api/ui' -TimeoutSec 5).role -eq 'device' } | Out-Null
    Install 'eef-installer.exe'
    Wait-Until 'the coordinator answers there instead' { (Status 51334).world } | Out-Null
    Check 'the node keeps its own address' ((Invoke-RestMethod -Uri 'http://127.0.0.1:51336/api/ui').role -eq 'device')
    $first = Wait-Until 'the node joined by itself' { Joined }
    Check-One-Place
    Check 'the node is named after the PC' ($first.name -eq $env:COMPUTERNAME)
    $here = 'http://127.0.0.1:51334/this-node'
    Check 'the dashboard of the network shows this node' ((Invoke-RestMethod -Uri "$here/api/ui").role -eq 'device')
    Check 'its page too' ((Invoke-WebRequest -Uri "$here/" -UseBasicParsing).Content -match 'id="shell"')
    Check 'it takes commands there' ($null -ne (Invoke-RestMethod -Uri "$here/api/commands/modules" -Method Post -ContentType 'application/json' -Body '{"list":{}}').modules)
    Check 'other sites cannot use it' ((Refused "$here/api/ui" @{ Origin = 'http://example.com' }) -eq 403)
    foreach ($name in 'eef', 'eefn') {
        $app = Get-ItemProperty -LiteralPath "$apps\$name"
        Check "Windows lists $($app.DisplayName) $($app.DisplayVersion)" ($app.DisplayVersion -and $app.EstimatedSize -gt 0 -and (Test-Path -LiteralPath $app.DisplayIcon))
        $size = (Get-Item -LiteralPath (Join-Path $places[$name] 'uninstall.exe')).Length
        Check "its uninstaller is small ($size bytes)" ($size -lt 3MB)
    }
    # What an update over the network does (crates/eefn/src/updater.rs).
    $listed = (Get-ItemProperty -LiteralPath "$apps\eefn").DisplayVersion
    foreach ($version in '99.0.0', $listed) {
        Check 'an update can say its version' ((Invoke-Program (Join-Path $places.eefn 'uninstall.exe') "--list $version --quiet") -eq 0)
        Check "Windows then lists $version" ((Get-ItemProperty -LiteralPath "$apps\eefn").DisplayVersion -eq $version)
    }
    Check 'the Start menu has both' (@(Get-ChildItem -LiteralPath $menu -Filter '*.lnk').Count -eq 2)
    if ($ExpectModule) {
        Wait-Until "$ExpectModule came along" { Test-Path -Path (Join-Path $places.eefn "modules\$ExpectModule\*\module.json") } | Out-Null
    }

    # The program goes, what is the person's stays; the coordinator keeps on.
    $mine = Join-Path $places.eefn 'my own file.txt'
    Set-Content -LiteralPath $mine -Value 'mine'
    Uninstall 'eefn'
    Check 'nothing of the node runs' (-not (Running $places.eefn))
    $connection = Join-Path $env:LOCALAPPDATA 'eef Connection'
    Check 'the coordinator can still be found, the node not' ((Test-Path -LiteralPath "$connection\local-eef.json") -and -not (Test-Path -LiteralPath "$connection\local-eefn.json"))
    Check 'the program is gone' (-not (Test-Path -LiteralPath (Join-Path $places.eefn 'eefn.exe')))
    Check 'its settings are still there' (Test-Path -LiteralPath (Join-Path $places.eefn 'config.json'))
    Check 'other files are still there' ((Get-Content -LiteralPath $mine) -eq 'mine')
    Check 'the coordinator still answers' (Status 51334)
    Check 'and says that this node is gone' ((Refused "$here/") -in 502, 503)
    Wait-Until 'the coordinator has its tray again' { Running $places.eef | Where-Object ProcessName -eq 'eef-tray' } 20 | Out-Null
    Check 'the node is out of the Start menu' (@(Get-ChildItem -LiteralPath $menu -Filter '*.lnk').Count -eq 1)

    Install $NodeInstaller
    $again = Wait-Until 'the node is back' { Joined }
    Check 'it is still the same node' ($again.node_id -eq $first.node_id -and @((Status 51334).world.devices).Count -eq 1)

    # Everything goes, but never a file that is not from eef.
    Uninstall 'eefn' -Everything
    Check 'only the other file is left' ((@(Get-ChildItem -LiteralPath $places.eefn -Force).Name -join ', ') -eq 'my own file.txt')
    Uninstall 'eef' -Everything
    Check 'the coordinator left nothing' (-not (Test-Path -LiteralPath $places.eef))
    Check 'the Start menu has nothing' (-not (Test-Path -LiteralPath $menu))
    Check 'nothing starts at sign-in' (-not (Get-ChildItem -Path (Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs\Startup') -Filter 'eef*'))
    Check 'the key of the network is gone' (-not (Test-Path -LiteralPath $connection))
    Check 'the logs of the tray too' (-not (Test-Path -LiteralPath (Join-Path $env:LOCALAPPDATA 'eef-tray')))
    Check 'Windows keeps no sandbox of a module' (-not (Get-ChildItem -Path (Join-Path $env:LOCALAPPDATA 'Packages') -Filter 'eef.module.*' -ErrorAction SilentlyContinue))
    Check 'nothing of eef runs' (-not (Get-Process eef, eefn, eef-tray, eef-connect -ErrorAction SilentlyContinue))
    Write-Host 'A new PC: passed'
} catch {
    Show-What-Is-Left
    throw
}
