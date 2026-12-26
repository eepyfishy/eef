[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$ReleaseDir,
    [string]$PreviousReleaseDir,
    [string]$ScratchBase,
    [ValidatePattern('^[0-9a-f]{40}$')][string]$ExpectedSourceCommit
)

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'installer-package-checks.ps1')
$workspace = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
$release = (Resolve-Path -LiteralPath $ReleaseDir).Path
$previousRelease = if ($PreviousReleaseDir) { (Resolve-Path -LiteralPath $PreviousReleaseDir).Path }
if ($previousRelease -eq $release) { throw 'Choose a separate prior release directory for the upgrade check' }
$base = if ($ScratchBase) { (Resolve-Path -LiteralPath $ScratchBase).Path } else { Join-Path $workspace '.validation' }
if ($ScratchBase -and -not (Test-Path -LiteralPath $base -PathType Container)) { throw 'ScratchBase must be an existing directory' }
$scratch = Join-Path $base ('install-test-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $scratch | Out-Null
$savedAppData = $env:APPDATA
$savedErrorLog = $env:EEF_INSTALLER_ERROR_LOG
$results = @()

function Invoke-Installer([string]$Installer, [string]$Destination, [string[]]$ExtraArguments) {
    $arguments = @('--install-dir', ('"' + $Destination + '"'), '--quiet') + $ExtraArguments
    $child = Start-Process -FilePath $Installer -ArgumentList $arguments -WindowStyle Hidden -PassThru
    if (-not $child.WaitForExit(180000)) { $child.Kill(); throw 'Installer test timed out' }
    $child.Refresh()
    if ($child.ExitCode -ne 0) { throw "Installer failed: $Installer (exit $($child.ExitCode)); see $env:EEF_INSTALLER_ERROR_LOG" }
}

# Quiet setup is a GUI-subsystem program: a failure must still reach stderr and a
# %TEMP% log, and a literal %VARIABLE% (as PowerShell passes it) must expand as cmd would.
function Start-QuietInstaller([string]$Installer, [string[]]$Arguments, [string]$Stderr) {
    $child = Start-Process -FilePath $Installer -ArgumentList $Arguments -WindowStyle Hidden -PassThru -RedirectStandardError $Stderr
    $null = $child.Handle
    if (-not $child.WaitForExit(180000)) { $child.Kill(); throw 'Quiet installer test timed out' }
    $child.WaitForExit()
    return $child.ExitCode
}

function Test-QuietInstallerReporting([string]$Installer, [string]$Destination, [string]$Name) {
    $saved = @{TEMP=$env:TEMP; TMP=$env:TMP; EEF_INSTALLER_ERROR_LOG=$env:EEF_INSTALLER_ERROR_LOG}
    $temp = Join-Path $scratch "$Name-temp"
    New-Item -ItemType Directory -Path $temp -Force | Out-Null
    try {
        $env:TEMP = $temp
        $env:TMP = $temp
        $env:EEF_INSTALLER_ERROR_LOG = $null
        $env:EEF_TEST_UNSET_INSTALL_ROOT = $null
        $stderr = Join-Path $scratch "$Name-quiet-failure-stderr.txt"
        $exit = Start-QuietInstaller $Installer @('--install-dir', '"%EEF_TEST_UNSET_INSTALL_ROOT%\setup"', '--quiet', '--no-launch') $stderr
        if ($exit -ne 1) { throw "Quiet installer failure exited $exit, not 1" }
        $text = [string](Get-Content -Raw -LiteralPath $stderr)
        if (-not $text.Contains('eef installation failed') -or -not $text.Contains('%EEF_TEST_UNSET_INSTALL_ROOT%') -or -not $text.Contains('eef-installer-error.log')) {
            throw "Quiet installer failure was not reported on stderr: $text"
        }
        $log = Join-Path $temp 'eef-installer-error.log'
        if (-not (Test-Path -LiteralPath $log) -or -not ([string](Get-Content -Raw -LiteralPath $log)).Contains('%EEF_TEST_UNSET_INSTALL_ROOT%')) {
            throw 'Quiet installer failure was not written to the %TEMP% error log'
        }
        $env:EEF_TEST_INSTALL_ROOT = Split-Path -Parent $Destination
        $literal = '"%EEF_TEST_INSTALL_ROOT%\' + (Split-Path -Leaf $Destination) + '"'
        $exit = Start-QuietInstaller $Installer @('--install-dir', $literal, '--quiet', '--no-launch', '--no-startup') (Join-Path $scratch "$Name-quiet-expand-stderr.txt")
        if ($exit -ne 0) { throw "Quiet upgrade through a literal %VARIABLE% install path exited $exit" }
        return [ordered]@{quiet_failure_stderr=$true;quiet_failure_temp_log=$true;literal_variable_path_expanded=$true}
    } finally {
        $env:TEMP = $saved.TEMP
        $env:TMP = $saved.TMP
        $env:EEF_INSTALLER_ERROR_LOG = $saved.EEF_INSTALLER_ERROR_LOG
        $env:EEF_TEST_INSTALL_ROOT = $null
    }
}

function Read-InstalledVersion([string]$Destination, [string]$Product) {
    $exe = Join-Path $Destination "$Product.exe"
    $version = (& $exe --version | Out-String).Trim()
    if ($LASTEXITCODE -ne 0) { throw "$Product executable failed its version check" }
    $manifest = Get-Content -Raw -LiteralPath (Join-Path $Destination 'bundle.json') | ConvertFrom-Json
    if ($manifest.name -cne $Product -or -not $manifest.version -or $version -cne "$Product $($manifest.version)") {
        throw "$Product executable identity differs from its bundle manifest"
    }
    return $version
}

function Assert-InstalledProvenance([string]$Destination, [string]$Product, [string]$VersionLabel, [string]$SourceCommit) {
    $provenance = Get-Content -Raw -LiteralPath (Join-Path $Destination 'provenance.json') | ConvertFrom-Json
    if ($provenance.source_commit -ine $SourceCommit -or $provenance.source_dirty -isnot [bool] -or $provenance.source_dirty) {
        throw "Installed $Product package does not record the expected clean source revision"
    }
    if ("$Product $($provenance.version)" -cne $VersionLabel) {
        throw "Installed package provenance version differs from $VersionLabel"
    }
}

function Test-PreviousInstallerUpgrade {
    param(
        [string]$Product,
        [string]$CandidateInstaller,
        [string]$CandidateVersion,
        [string]$CandidateBinary,
        [string]$ConfigRelative,
        [string]$StartupName
    )
    $oldInstaller = Join-Path $previousRelease "$Product-installer.exe"
    $oldHash = (Get-FileHash -LiteralPath $oldInstaller -Algorithm SHA256).Hash.ToLowerInvariant()
    $candidateHash = (Get-FileHash -LiteralPath $CandidateInstaller -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($oldHash -ceq $candidateHash) { throw "Previous and candidate installers have identical bytes for $Product" }
    & (Join-Path $PSScriptRoot 'scan-windows.ps1') -Path $oldInstaller -ReportPath (Join-Path $scratch "$Product-previous-scan.json")

    $destination = Join-Path $scratch ("previous-" + $Product)
    $config = Join-Path $destination $ConfigRelative
    $binary = Join-Path $destination "$Product.exe"
    $expectedStartup = $Product -eq 'eefn'
    $startupArgument = if ($expectedStartup) { '--startup' } else { '--no-startup' }
    $candidateAppData = $env:APPDATA
    try {
        $env:APPDATA = Join-Path $scratch 'previous-appdata'
        $startup = Join-Path $env:APPDATA ('Microsoft\Windows\Start Menu\Programs\Startup\' + $StartupName)
        $legacyName = if ($Product -eq 'eef') { 'eef Coordinator.cmd' } else { 'eef Node.cmd' }
        $legacyStartup = Join-Path $env:APPDATA ('Microsoft\Windows\Start Menu\Programs\Startup\' + $legacyName)
        Invoke-Installer $oldInstaller $destination @($startupArgument, '--no-launch')
        $oldVersion = Read-InstalledVersion $destination $Product
        if ($oldVersion -ceq $CandidateVersion) { throw "Choose two different release versions for the $Product upgrade check" }
        if (((Test-Path -LiteralPath $startup) -or (Test-Path -LiteralPath $legacyStartup)) -ne $expectedStartup) { throw "Prior $Product installer did not apply the requested startup choice" }

        if ($Product -eq 'eefn') {
            $node = Get-Content -Raw -LiteralPath $config | ConvertFrom-Json
            $node.node_id = 'installer-upgrade-fixture'
            $node.name = 'Installer upgrade fixture'
            [IO.File]::WriteAllText($config, ($node | ConvertTo-Json -Depth 32), [Text.UTF8Encoding]::new($false))
        }
        $configHash = (Get-FileHash -LiteralPath $config -Algorithm SHA256).Hash
        Invoke-Installer $CandidateInstaller $destination @('--no-launch')
        if ((Read-InstalledVersion $destination $Product) -cne $CandidateVersion) { throw "Upgrade did not select the expected $Product version" }
        if ($ExpectedSourceCommit) { Assert-InstalledProvenance $destination $Product $CandidateVersion $ExpectedSourceCommit }
        if ((Get-FileHash -LiteralPath $config -Algorithm SHA256).Hash -cne $configHash) { throw "Upgrade modified the prior $Product configuration" }
        if ((Test-Path -LiteralPath $startup) -ne $expectedStartup) { throw "Upgrade changed the prior $Product startup choice" }
        if (Test-Path -LiteralPath $legacyStartup) { throw "Upgrade left the earlier $Product sign-in launcher in place" }
        if ((Get-FileHash -LiteralPath $binary -Algorithm SHA256).Hash -cne (Get-FileHash -LiteralPath $CandidateBinary -Algorithm SHA256).Hash) {
            throw "Upgraded $Product binary differs from the fresh installation"
        }
        $inventory = Assert-InstalledInventory -Destination $destination -Product $Product
        if ($Product -ceq 'eefn') {
            # The earlier package bundled Python; the upgrade keeps it as eef.python.
            Invoke-InstalledRuntimeProbe -Executable $binary -Arguments 'modules list'
            $kept = Get-RecordedPythonModule -Destination $destination
            if ((Get-ModulePythonFolder $kept.location) -ne (Join-Path $destination 'python')) { throw 'The upgrade did not keep the earlier bundled Python where it was' }
            Test-BundledMediaRuntime -Destination $destination
        }
        Write-Host "Installed-package upgrade passed for $Product ($oldVersion -> $CandidateVersion)"
        return [ordered]@{
            previous_version = $oldVersion
            previous_installer_sha256 = $oldHash
            candidate_installer_sha256 = $candidateHash
            configuration_preserved = $true
            startup_enabled = $expectedStartup
            matches_fresh_binary = $true
            immutable_files_verified = $inventory.immutable_files_verified
            mutable_files_skipped = $inventory.mutable_files_skipped
            bundled_runtimes_probed = ($Product -ceq 'eefn')
        }
    } finally {
        $env:APPDATA = $candidateAppData
    }
}

try {
    $env:APPDATA = Join-Path $scratch 'appdata'
    $env:EEF_INSTALLER_ERROR_LOG = Join-Path $scratch 'installer-error.txt'
    foreach ($name in @('eef', 'eefn')) {
        $installer = Join-Path $release "$name-installer.exe"
        & (Join-Path $PSScriptRoot 'scan-windows.ps1') -Path $installer -ReportPath (Join-Path $scratch "$name-scan.json")
        $destination = Join-Path $scratch $name
        Invoke-Installer $installer $destination @('--startup')
        $configRelative = if ($name -eq 'eef') { 'config\default_identity.yaml' } else { 'config.json' }
        $config = Join-Path $destination $configRelative
        $before = (Get-FileHash -LiteralPath $config -Algorithm SHA256).Hash
        # Since 0.4.1 sign-in starts the eef tray through a shell link.
        $startupName = if ($name -eq 'eef') { 'eef coordinator.lnk' } else { 'eef node.lnk' }
        $startup = Join-Path $env:APPDATA ('Microsoft\Windows\Start Menu\Programs\Startup\' + $startupName)
        if (-not (Test-Path -LiteralPath $startup)) { throw 'Opt-in startup entry was not created' }
        # Simulate a previous in-app update before a manual installer upgrade.
        $selection = Join-Path $destination 'current.txt'
        [IO.File]::WriteAllText($selection, '0.0.1', [Text.UTF8Encoding]::new($false))
        $retainedVersion = Join-Path $destination 'versions\0.0.1'
        New-Item -ItemType Directory -Path $retainedVersion -Force | Out-Null
        [IO.File]::WriteAllText((Join-Path $retainedVersion 'preserve.txt'), 'existing version fixture')
        Invoke-Installer $installer $destination @()
        if (Test-Path -LiteralPath $selection) { throw 'Manual upgrade retained a stale update selection; it could launch the old app' }
        $savedSelections = @(Get-ChildItem -LiteralPath $destination -File -Filter 'current.before-manual-install-*.txt')
        if (-not ($savedSelections | Where-Object { (Get-Content -Raw -LiteralPath $_.FullName).Trim() -eq '0.0.1' })) { throw 'Previous update selection was not backed up' }
        if ((Get-Content -Raw -LiteralPath (Join-Path $retainedVersion 'preserve.txt')) -ne 'existing version fixture') { throw 'Manual upgrade removed an existing version' }
        if (-not (Test-Path -LiteralPath $startup)) { throw 'Quiet upgrade removed the existing startup choice' }
        if ((Get-FileHash -LiteralPath $config -Algorithm SHA256).Hash -ne $before) { throw 'Upgrade changed user configuration' }
        Invoke-Installer $installer $destination @('--no-startup')
        if (Test-Path -LiteralPath $startup) { throw 'Explicit startup removal failed' }
        $quietReporting = Test-QuietInstallerReporting -Installer $installer -Destination $destination -Name $name

        $binary = Join-Path $destination "$name.exe"
        $unexpected = Get-CimInstance Win32_Process -Filter "Name='$name.exe'" | Where-Object ExecutablePath -eq $binary
        if ($unexpected) { throw 'Quiet installer unexpectedly launched the application' }
        $inventory = Assert-InstalledInventory -Destination $destination -Product $name
        $version = Read-InstalledVersion $destination $name
        if ($ExpectedSourceCommit) { Assert-InstalledProvenance $destination $name $version $ExpectedSourceCommit }
        if ($name -eq 'eefn') {
            $node = Get-Content -Raw -LiteralPath $config | ConvertFrom-Json
            if ($node.models.ollama.selected.Count -or $node.models.llamacpp.slots.Count -or $node.endpoints.Count) { throw 'Fresh node unexpectedly configured a model or endpoint' }
            # The connect helper comes along and is on; turned off, it stays off
            # through another setup.
            Invoke-InstalledRuntimeProbe -Executable $binary -Arguments 'modules list'
            $connect = (Get-Content -Raw -LiteralPath (Join-Path $destination 'modules.json') | ConvertFrom-Json).modules.'eef.connect'
            if (-not $connect -or $connect.enabled -ne $true) { throw 'A fresh eef node does not have eef.connect turned on' }
            $connectProgram = Join-Path $destination ('modules/eef.connect/' + $connect.version + '/bin/eef-connect.exe')
            Invoke-InstalledRuntimeProbe -Executable $connectProgram -Arguments '--version'
            Invoke-InstalledRuntimeProbe -Executable $binary -Arguments 'modules disable eef.connect'
            Invoke-Installer $installer $destination @('--no-startup')
            Invoke-InstalledRuntimeProbe -Executable $binary -Arguments 'modules list'
            $connect = (Get-Content -Raw -LiteralPath (Join-Path $destination 'modules.json') | ConvertFrom-Json).modules.'eef.connect'
            if ($connect.enabled -ne $false) { throw 'Setup turned eef.connect back on' }
            # Fresh installs are core-only; Python is the eef.python module archive.
            if (Test-Path -LiteralPath (Join-Path $destination 'python/python.exe')) { throw 'A fresh eef node installed the Python runtime' }
            $moduleArchive = @(Get-ChildItem -LiteralPath $release -File -Filter 'eef.python-*-module.zip')
            if ($moduleArchive.Count -ne 1) { throw 'Expected one eef.python module archive beside the installers' }
            # No --sha256: the archive must match module-pins.json shipped with eefn.exe.
            Invoke-InstalledRuntimeProbe -Executable $binary -Arguments ('modules install "' + $moduleArchive[0].FullName + '"') -TimeoutSeconds 120
            $installedModule = Get-RecordedPythonModule -Destination $destination
            $modulePython = Join-Path $destination ('modules/eef.python/' + $installedModule.version + '/python/python.exe')
            Test-BundledMediaRuntime -Destination $destination -Python $modulePython

            # Upgrade from a package that bundled Python: its runtime stays in
            # python/ (the installer removes no earlier files) and is recorded.
            $upgraded = Join-Path $scratch 'eefn-kept-python'
            Invoke-Installer $installer $upgraded @('--no-startup')
            $unpacked = Join-Path $scratch 'eef.python-unpacked'
            Expand-Archive -LiteralPath $moduleArchive[0].FullName -DestinationPath $unpacked
            Copy-Item -Path (Join-Path $unpacked 'python\*') -Destination (Join-Path $upgraded 'python') -Recurse -Force
            Invoke-Installer $installer $upgraded @('--no-startup')
            if (-not (Test-Path -LiteralPath (Join-Path $upgraded 'python/python.exe'))) { throw 'Upgrading removed the earlier bundled Python' }
            Invoke-InstalledRuntimeProbe -Executable (Join-Path $upgraded 'eefn.exe') -Arguments 'modules list'
            $kept = Get-RecordedPythonModule -Destination $upgraded
            if ((Get-ModulePythonFolder $kept.location) -ne (Join-Path $upgraded 'python')) { throw 'The upgrade did not keep the earlier bundled Python where it was' }
            Test-BundledMediaRuntime -Destination $upgraded
        }
        $result = [ordered]@{product=$name;version=$version;inventory_files=$inventory.inventory_files;immutable_files_verified=$inventory.immutable_files_verified;mutable_files_skipped=$inventory.mutable_files_skipped;quiet_launch_disabled=$true;startup_preserved=$true;config_preserved=$true;manual_upgrade_selects_new_root=$true;previous_update_selection_backed_up=$true;quiet_reporting=$quietReporting}
        if ($ExpectedSourceCommit) {
            $result['source_commit'] = $ExpectedSourceCommit.ToLowerInvariant()
            $result['installer_sha256'] = (Get-FileHash -LiteralPath $installer -Algorithm SHA256).Hash.ToLowerInvariant()
        }
        if ($previousRelease) {
            $result['previous_installer_upgrade'] = Test-PreviousInstallerUpgrade -Product $name -CandidateInstaller $installer -CandidateVersion $version -CandidateBinary $binary -ConfigRelative $configRelative -StartupName $startupName
        }
        $results += $result
    }
    [IO.File]::WriteAllText((Join-Path $scratch 'results.json'), (ConvertTo-Json -InputObject $results -Depth 4), [Text.UTF8Encoding]::new($false))
    Write-Host "Installer validation passed. Evidence: $scratch"
} finally {
    # Setup lists what it installs in Windows; these folders are only for the test.
    foreach ($name in 'eef', 'eefn') {
        $listed = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\$name"
        $place = [string](Get-ItemProperty -LiteralPath $listed -ErrorAction SilentlyContinue).InstallLocation
        if ($place.StartsWith($scratch + '\', 'OrdinalIgnoreCase')) { Remove-Item -LiteralPath $listed -Recurse }
    }
    $env:APPDATA = $savedAppData
    $env:EEF_INSTALLER_ERROR_LOG = $savedErrorLog
}
