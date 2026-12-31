# What tools/test-new-pc.ps1 and tools/test-upgrade.ps1 share: they start this
# file with $ReleaseDir set. Only for GitHub's throwaway PCs.
$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true') { throw 'This test installs and removes eef for the signed-in account. It runs only on GitHub.' }
$release = (Resolve-Path -LiteralPath $ReleaseDir).Path
$places = @{ eef = Join-Path $env:LOCALAPPDATA 'eef'; eefn = Join-Path $env:LOCALAPPDATA 'eefn' }
$apps = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall'
$menu = Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs\eef'
foreach ($name in $places.Keys) {
    if ((Test-Path -LiteralPath $places[$name]) -or (Test-Path -LiteralPath "$apps\$name")) { throw "This PC already has $name" }
}

function Wait-Until([string]$What, [scriptblock]$Done, [int]$Seconds = 90) {
    $deadline = (Get-Date).AddSeconds($Seconds)
    while ($true) {
        $answer = try { & $Done } catch { $null }
        if ($answer) { Write-Host "ok   $What"; return $answer }
        if ((Get-Date) -gt $deadline) { throw "Waited $Seconds s for: $What" }
        Start-Sleep -Milliseconds 500
    }
}
function Check([string]$What, $Value) { if (-not $Value) { throw "Not so: $What" }; Write-Host "ok   $What" }
# Start-Process -Wait would also wait for eef, which the program leaves running.
function Invoke-Program([string]$Path, [string]$Arguments) {
    $started = Start-Process -FilePath $Path -ArgumentList $Arguments -PassThru -WindowStyle Hidden
    $null = $started.Handle
    if (-not $started.WaitForExit(180000)) { throw "$Path did not end" }
    $started.ExitCode
}
# -Update is an update of what runs, with nothing said about starting it.
function Install([string]$File, [switch]$Close, [switch]$Update) {
    $arguments = $(if ($Update) { '--quiet --close' } else { '--quiet --launch --startup' }) + $(if ($Close) { ' --close' })
    Check "$File installs without asking for a folder" ((Invoke-Program (Join-Path $release $File) $arguments) -eq 0)
}
# Exactly what Windows runs, plus one more option when everything goes.
function Uninstall([string]$Name, [switch]$Everything) {
    $command = (Get-ItemProperty -LiteralPath "$apps\$Name").QuietUninstallString
    if ($command -notmatch '^"([^"]+)" (.+)$') { throw "Windows cannot run: $command" }
    $arguments = $Matches[2] + $(if ($Everything) { ' --delete-data' })
    $program = $Matches[1]
    Check "the uninstaller of $Name starts" ((Invoke-Program $program $arguments) -eq 0)
    Wait-Until "$Name is no longer among the installed apps" { -not (Test-Path -LiteralPath "$apps\$Name") } | Out-Null
}
function Running([string]$Folder) { @(Get-Process | Where-Object { $_.Path -and $_.Path.StartsWith($Folder + '\', 'OrdinalIgnoreCase') }) }
# Windows Firewall knows a program by its path and asks again for a new one.
function Check-One-Place {
    $one = Join-Path $places.eef 'module-programs\eef\eef.exe'
    Check 'eef runs from its one place' (@(Get-Process eef).Path -contains $one)
    Check 'and only that listens to other PCs' (@(Get-NetTCPConnection -State Listen -LocalPort 51335 | ForEach-Object { (Get-Process -Id $_.OwningProcess).Path } | Sort-Object -Unique) -join ',' -eq $one)
}
function Status([int]$Port) { Invoke-RestMethod -Uri "http://127.0.0.1:$Port/api/status" -TimeoutSec 5 }
function Refused([string]$Uri, [hashtable]$Headers = @{}) {
    try { $null = Invoke-WebRequest -Uri $Uri -Headers $Headers -UseBasicParsing; 0 } catch { [int]$_.Exception.Response.StatusCode }
}
function Joined { (Status 51334).world.devices | Where-Object connected }

$errors = Join-Path $env:RUNNER_TEMP 'new-pc-installer-error.txt'
$env:EEF_INSTALLER_ERROR_LOG = $errors
function Show-What-Is-Left {
    if (Test-Path -LiteralPath $errors) { Get-Content -LiteralPath $errors | Write-Host }
    foreach ($place in $places.Values) {
        if (Test-Path -LiteralPath $place) {
            Write-Host "Left in ${place}: $((Get-ChildItem -LiteralPath $place -Force).Name -join ', ')"
            Write-Host "Running from it: $((Running $place).ProcessName -join ', ')"
        }
    }
}
