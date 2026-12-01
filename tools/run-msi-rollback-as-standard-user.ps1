# Dispatch-only diagnostic for disposable GitHub-hosted Windows runners.
# Runs the unchanged opt-in MSI failed-upgrade rollback probe
# (tools/test-msi-upgrade.mjs --rollback) as a throwaway standard user, because
# the probe requires a non-administrator token and hosted runners are elevated.
# The random password exists only in this process and is never printed or saved.
# Only probe logs/reports are copied out; synthetic packages are not uploaded.
param([Parameter(Mandatory)][string]$ExpectedSourceCommit,
    [ValidateSet('upgrade','first-install','first-install-elevated')][string]$Mode = 'upgrade')
# first-install-elevated: the elevated runner account itself installs per-machine
# (ALLUSERS=1); no throwaway account and no Installer policy change.
$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted') {
    throw 'This probe creates a local account and may only run on a disposable GitHub-hosted runner'
}
if ($PSVersionTable.PSEdition -ne 'Desktop' -or $PSVersionTable.PSVersion.Major -ne 5) { throw 'MSI fixtures require Windows PowerShell 5.1' }
$workspace = (Get-Location).Path
if ((& git rev-parse HEAD).Trim() -cne $ExpectedSourceCommit) { throw 'Checked-out source differs from the dispatched commit' }
$evidence = Join-Path $workspace 'msi-probe-evidence'
New-Item -ItemType Directory -Path $evidence | Out-Null
$probeRoot = Join-Path $env:SystemDrive ('eef-msi-probe-' + [guid]::NewGuid().ToString('N').Substring(0, 8))
New-Item -ItemType Directory -Path $probeRoot | Out-Null
Copy-Item -LiteralPath (Join-Path $workspace 'tools') -Destination (Join-Path $probeRoot 'tools') -Recurse
$node = (Get-Command node.exe -CommandType Application -ErrorAction Stop | Select-Object -First 1).Source

$bytes = New-Object byte[] 24
[Security.Cryptography.RandomNumberGenerator]::Create().GetBytes($bytes)
$plain = [Convert]::ToBase64String($bytes) + 'aA1!'
$secure = ConvertTo-SecureString -String $plain -AsPlainText -Force
$plain = $null
$user = 'eefmsi' + (Get-Random -Minimum 10000 -Maximum 99999)
# Windows Server images reject non-managed per-user installs by non-admins by
# default (1625, "Non-assigned apps are disabled for non-admin users"). Relax
# that machine policy on this disposable runner only, record the prior value,
# and restore it afterwards. This is NOT client acceptance.
$policyKey = 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\Installer'
$priorPolicy = (Get-ItemProperty -LiteralPath $policyKey -Name DisableMSI -ErrorAction SilentlyContinue).DisableMSI
$elevated = $Mode -ceq 'first-install-elevated'
$report = [ordered]@{
    environment_label = $(if ($elevated) { 'Windows Server, elevated per-machine on disposable runner; not client acceptance' } else { 'Windows Server, Installer policy relaxed on disposable runner; not client acceptance' })
    prior_disable_msi = $priorPolicy
    source_commit = $ExpectedSourceCommit; runner_os = [Environment]::OSVersion.VersionString
    msi_dll_version = (Get-Item (Join-Path $env:SystemRoot 'System32\msi.dll')).VersionInfo.ProductVersion
    probe = if ($Mode -ceq 'upgrade') { 'node tools/test-msi-upgrade.mjs --rollback (unchanged)' } else { 'node tools/test-msi-first-install-rollback.mjs (failed first install, no prior product)' }
    mode = $Mode; account = $(if ($elevated) { 'elevated runner account (per-machine, ALLUSERS=1)' } else { 'throwaway local standard user' })
    started_utc = [DateTime]::UtcNow.ToString('o'); exit_code = $null; completed = $false
}
try {
    if (-not $elevated) {
    if (-not (Test-Path -LiteralPath $policyKey)) { New-Item -Path $policyKey -Force | Out-Null }
    New-ItemProperty -LiteralPath $policyKey -Name DisableMSI -PropertyType DWord -Value 0 -Force | Out-Null
    $report.applied_disable_msi = 0
    New-LocalUser -Name $user -Password $secure -AccountNeverExpires -PasswordNeverExpires -UserMayNotChangePassword -Description 'eef MSI rollback probe (disposable runner)' | Out-Null
    Add-LocalGroupMember -SID 'S-1-5-32-545' -Member $user
    & icacls.exe $probeRoot /grant "${user}:(OI)(CI)M" /T /Q | Out-Null
    if ($LASTEXITCODE -ne 0) { throw 'Could not grant the probe user access to its working copy' }
    }
    $run = Join-Path $probeRoot 'run-probe.cmd'
    $lines = @('@echo off', 'set EEF_TEST_ALLOW_MSI_INSTALL=1', $(if ($elevated) { 'set EEF_PROBE_PER_MACHINE=1' } else { 'rem per-user' }), ('cd /d "' + $probeRoot + '"'),
        $(if ($Mode -ceq 'upgrade') { '"' + $node + '" tools\test-msi-upgrade.mjs --rollback' } else { '"' + $node + '" tools\test-msi-first-install-rollback.mjs' }), 'exit /b %ERRORLEVEL%')
    [IO.File]::WriteAllLines($run, $lines, (New-Object Text.ASCIIEncoding))
    $start = @{ FilePath = $env:ComSpec; ArgumentList = @('/d', '/c', ('"' + $run + '"')); WorkingDirectory = $probeRoot; WindowStyle = 'Hidden'; PassThru = $true
        RedirectStandardOutput = (Join-Path $evidence 'probe-stdout.txt'); RedirectStandardError = (Join-Path $evidence 'probe-stderr.txt') }
    if (-not $elevated) { $start.Credential = New-Object Management.Automation.PSCredential ($user, $secure); $start.LoadUserProfile = $true }
    $child = Start-Process @start
    $handle = $child.Handle
    if (-not $child.WaitForExit(2400000)) { $child.Kill(); throw 'Probe exceeded its 40-minute bound' }
    $report.exit_code = $child.ExitCode
    $report.completed = $true
} finally {
    $report.finished_utc = [DateTime]::UtcNow.ToString('o')
    $validation = Join-Path $probeRoot '.validation'
    if (Test-Path -LiteralPath $validation) {
        Get-ChildItem -LiteralPath $validation -Recurse -File -Include *.log, *.json, *.txt |
            Where-Object { $_.Length -le 16MB } | ForEach-Object {
                $relative = $_.FullName.Substring($validation.Length).TrimStart('\') -replace '[\\/]', '__'
                Copy-Item -LiteralPath $_.FullName -Destination (Join-Path $evidence $relative)
            }
    }
    $report | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath (Join-Path $evidence 'probe-report.json') -Encoding UTF8
    if (-not $elevated) {
    try { Remove-LocalUser -Name $user -ErrorAction Stop } catch { Write-Warning 'Throwaway probe account was not removed; the runner is disposable' }
    try {
        if ($null -eq $priorPolicy) { Remove-ItemProperty -LiteralPath $policyKey -Name DisableMSI -ErrorAction Stop }
        else { New-ItemProperty -LiteralPath $policyKey -Name DisableMSI -PropertyType DWord -Value $priorPolicy -Force | Out-Null }
    } catch { Write-Warning 'Installer policy was not restored; the runner is disposable' }
    }
    $secure = $null
}
# Echo the small text evidence into the job log so it can be read without
# downloading the artifact. MSI verbose logs: only their last lines.
foreach ($name in 'probe-report.json', 'probe-stdout.txt', 'probe-stderr.txt') {
    $file = Join-Path $evidence $name
    if (Test-Path -LiteralPath $file) { Write-Output "===== $name ====="; Get-Content -LiteralPath $file -Tail 200 }
}
Get-ChildItem -LiteralPath $evidence -File | Where-Object { $_.Name -like '*helper.log' -or $_.Name -like '*native-exit.json' } |
    Sort-Object LastWriteTime | Select-Object -Last 4 | ForEach-Object { Write-Output ('===== ' + $_.Name + ' ====='); Get-Content -LiteralPath $_.FullName -Tail 60 }
Get-ChildItem -LiteralPath $evidence -File | Where-Object { $_.Name -like '*.msi.log' } |
    Sort-Object LastWriteTime | Select-Object -Last 1 | ForEach-Object {
        Write-Output ('===== ' + $_.Name + ' (lines with errors/rollback, then tail) =====')
        Get-Content -LiteralPath $_.FullName | Select-String -Pattern 'Error|error 5|Rollback|Return value 3|denied' | Select-Object -Last 60 | ForEach-Object { $_.Line }
        Get-Content -LiteralPath $_.FullName -Tail 40
    }
Write-Output ('Rollback probe exit code: ' + $report.exit_code)
if ($report.exit_code -ne 0) { exit 1 }
