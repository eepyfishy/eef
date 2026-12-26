[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidatePattern('^[0-9a-f]{40}$')][string]$ExpectedSourceCommit,
    [ValidateSet('stored-results','interpreter-policies')][string]$FixtureKind='stored-results'
)

$ErrorActionPreference='Stop'
$FixtureKind=$FixtureKind.ToLowerInvariant()
# This integration consumes apps built on the disposable hosted runner. Never
# turn it into an implicit download, local build, installer or model bootstrap.
if ($env:GITHUB_ACTIONS -cne 'true') { throw 'Hosted application fixture requires GitHub Actions; no local app execution started' }
$workspace=[IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
$source=(& git -C $workspace rev-parse HEAD | Out-String).Trim()
if ($LASTEXITCODE -ne 0 -or $source -cne $ExpectedSourceCommit) { throw 'Hosted application source differs' }
$dirty=@(& git -C $workspace status --porcelain)
if ($LASTEXITCODE -ne 0 -or $dirty.Count) { throw 'Clean hosted application source required' }
$versionLines=@(Select-String -LiteralPath (Join-Path $workspace 'Cargo.toml') -Pattern '^version = "([^"]+)"$')
if ($versionLines.Count -ne 1) { throw 'Expected one workspace version' }
$version=$versionLines[0].Matches[0].Groups[1].Value
$binaryDir=Join-Path $workspace '.validation/windows-applications'
$checker=Join-Path $PSScriptRoot 'check-windows-application-build.ps1'
$manifest=& $checker -ApplicationBuildDir $binaryDir -ExpectedSourceCommit $source -ExpectedVersion $version
$manifestHash=(Get-FileHash -LiteralPath (Join-Path $binaryDir 'application-build.json') -Algorithm SHA256).Hash.ToLowerInvariant()
$nodeCommand=@(Get-Command node.exe -CommandType Application -ErrorAction Stop)[0]
$node=$nodeCommand.Path
if ($node -isnot [string] -or -not [IO.Path]::IsPathRooted($node) -or -not (Test-Path -LiteralPath $node -PathType Leaf)) { throw 'Hosted Node executable selection is unavailable' }
$fixtureFile='test-stored-results.mjs'
$fixtureDirectories='stored-results-*'
$proofDirectory='hosted-application-fixture'
$successMarker='Stored result command validation passed.'
$allowedPhases=@('startup','one-explicit-grant','offline-executor','coordinator-restart')
$sourcePaths=@('tools/test-stored-results.mjs','tools/local-test-network.mjs','config/default_identity.yaml','config/node.example.json')
$logicalNodes=2
$finiteGrant=$true
$reportType='hosted_windows_application_fixture'
$proofPrefix='eef hosted application fixture proof: '
if ($FixtureKind -ceq 'interpreter-policies') {
    $fixtureFile='test-interpreter-policy-commands.mjs'
    $fixtureDirectories='interpreter-policy-commands-*'
    $proofDirectory='hosted-policy-application-fixture'
    $successMarker='Model-free interpreter policy command validation passed.'
    $allowedPhases=@('startup','offline-assistant','model-capacity','unprovisioned-policy','private-pairing','owner-policy-commands')
    $sourcePaths=@('tools/test-interpreter-policy-commands.mjs','tools/interpreter-policy-checks.mjs','tools/interpreter-command-checks.mjs','tools/local-test-network.mjs','config/default_identity.yaml','config/node.example.json')
    $logicalNodes=1
    $finiteGrant=$false
    $reportType='hosted_windows_policy_fixture'
    $proofPrefix='eef hosted policy fixture proof: '
}
$fixture=Join-Path $PSScriptRoot $fixtureFile
$fixtureHash=(Get-FileHash -LiteralPath $fixture -Algorithm SHA256).Hash.ToLowerInvariant()
$validation=Join-Path $workspace '.validation'
$proofDir=Join-Path $validation $proofDirectory
if (Test-Path -LiteralPath $proofDir) { throw 'Preserve the original hosted application fixture attempt; no replay started' }
$before=[Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
foreach ($entry in Get-ChildItem -LiteralPath $validation -Directory -Filter $fixtureDirectories) { [void]$before.Add($entry.FullName) }
New-Item -ItemType Directory -Path $proofDir | Out-Null
$attempt=[ordered]@{source_commit=$source;fixture_sha256=$fixtureHash;manifest_sha256=$manifestHash;admission_only=$true;files_executed=$false;observed_utc=[DateTime]::UtcNow.ToString('o')}
[IO.File]::WriteAllText((Join-Path $proofDir 'attempt.json'),($attempt | ConvertTo-Json),[Text.UTF8Encoding]::new($false))

# Services retain installation ownership metadata next to their executable.
# Execute a runner-local copy; never mutate the directory uploaded as the build.
$runtimeDir=Join-Path $proofDir 'applications'
New-Item -ItemType Directory -Path $runtimeDir | Out-Null
foreach ($name in @('application-build.json')+@($manifest.files | ForEach-Object { $_.name })) {
    Copy-Item -LiteralPath (Join-Path $binaryDir $name) -Destination (Join-Path $runtimeDir $name)
}
$null=& $checker -ApplicationBuildDir $runtimeDir -ExpectedSourceCommit $source -ExpectedVersion $version

$info=[Diagnostics.ProcessStartInfo]::new()
$info.FileName=$node
$info.Arguments='"'+$fixture+'"'
$info.WorkingDirectory=$workspace
$info.UseShellExecute=$false
$info.CreateNoWindow=$true
$info.RedirectStandardOutput=$true
$info.RedirectStandardError=$true
$info.EnvironmentVariables['EEF_TEST_BINARY_DIR']=$runtimeDir
# The applications must use their supplied runtime DLLs. No compiler-directory
# fallback is available to this fixture or its native children.
$info.EnvironmentVariables['PATH']=(Join-Path $env:SystemRoot 'System32')+';'+$env:SystemRoot
foreach ($name in 'GH_TOKEN','GITHUB_TOKEN','GH_ENTERPRISE_TOKEN','GITHUB_ENTERPRISE_TOKEN') { $info.EnvironmentVariables.Remove($name) }
$process=[Diagnostics.Process]::Start($info)
$nativeHandle=$process.Handle
try {
    $stdout=$process.StandardOutput.ReadToEndAsync()
    $stderr=$process.StandardError.ReadToEndAsync()
    # The checked-in fixture owns bounded commands and native cleanup. Do not
    # kill/replay it because an outer observer stopped receiving output.
    $process.WaitForExit()
    $exitCode=$process.ExitCode
    $out=$stdout.GetAwaiter().GetResult()
    $err=$stderr.GetAwaiter().GetResult()
} finally { $process.Dispose() }
[IO.File]::WriteAllText((Join-Path $proofDir 'PRIVATE-driver.json'),([ordered]@{exit_code=$exitCode;stdout=$out;stderr=$err} | ConvertTo-Json),[Text.UTF8Encoding]::new($false))
$created=@(Get-ChildItem -LiteralPath $validation -Directory -Filter $fixtureDirectories | Where-Object { -not $before.Contains($_.FullName) })
if ($created.Count -ne 1) { throw 'Hosted fixture evidence directory is ambiguous' }
$resultFile=Join-Path $created[0].FullName 'results.json'
$result=Get-Content -LiteralPath $resultFile -Raw | ConvertFrom-Json
if ($exitCode -ne 0) {
    $phase='unavailable'
    if ($result.phase -cin $allowedPhases) { $phase=$result.phase }
    $failure=[ordered]@{passed=$false;source_commit=$source;fixture=('tools/'+$fixtureFile);phase=$phase;exit_code=$exitCode;stable_release_accepted=$false}
    [IO.File]::WriteAllText((Join-Path $proofDir 'results.json'),($failure | ConvertTo-Json),[Text.UTF8Encoding]::new($false))
    Write-Output ('eef hosted application fixture failure: '+($failure | ConvertTo-Json -Compress))
    throw 'Hosted public-command fixture failed; private runner evidence retained'
}
if ($result.passed -isnot [bool] -or -not $result.passed -or
    $result.models_started -isnot [bool] -or $result.models_started -or
    $result.physical_two_pc -isnot [bool] -or $result.physical_two_pc -or
    $result.fixture_inventory_requests -ne 0 -or $out -notmatch [regex]::Escape($successMarker)) { throw 'Hosted fixture outcome is not the required model-free result' }
if ($FixtureKind -ceq 'interpreter-policies' -and (
    $result.logical_nodes -ne 1 -or $result.policy_commands_verified -isnot [bool] -or -not $result.policy_commands_verified -or
    $result.execution_grants_issued -isnot [bool] -or $result.execution_grants_issued)) { throw 'Hosted policy fixture outcome is incomplete' }

$owned=[IO.Path]::GetFullPath($runtimeDir).TrimEnd('\')
$observed=@(Get-CimInstance Win32_Process -Filter "Name='eef.exe' OR Name='eefn.exe' OR Name='eef-installer-stub.exe'")
if (@($observed | Where-Object { -not $_.ExecutablePath }).Count) { throw 'Application process ownership could not be inspected; exit remains unconfirmed' }
$remaining=@($observed | Where-Object {
    $_.ExecutablePath -and [IO.Path]::GetDirectoryName($_.ExecutablePath).TrimEnd('\') -ieq $owned
})
if ($remaining.Count) { throw 'Hosted application exit remains unconfirmed; no process was forcibly released' }
# Retain the stable ownership file. Validate every payload and reject all
# unlisted runtime contents; do not erase a live process's ownership metadata.
function Assert-HostedRuntimeInventory {
    param([string]$Directory,$Manifest,[string]$ManifestHash)
    $allowed=[Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
    foreach ($entry in $Manifest.files) {
        [void]$allowed.Add($entry.name)
        $file=Get-Item -LiteralPath (Join-Path $Directory $entry.name) -Force
        if ($file.PSIsContainer -or ($file.Attributes -band [IO.FileAttributes]::ReparsePoint) -or
            $file.Length -ne $entry.bytes -or (Get-FileHash -LiteralPath $file.FullName -Algorithm SHA256).Hash.ToLowerInvariant() -cne $entry.sha256) { throw 'Hosted runtime payload differs' }
    }
    [void]$allowed.Add('application-build.json')
    [void]$allowed.Add('.package-use.lock')
    # Their own logs (docs/LOGS.md): a plain folder with nothing but those files.
    $logs=Get-Item -LiteralPath (Join-Path $Directory 'logs') -Force -ErrorAction SilentlyContinue
    if ($logs) {
        if (-not $logs.PSIsContainer -or ($logs.Attributes -band [IO.FileAttributes]::ReparsePoint)) { throw 'Unexpected hosted log folder' }
        foreach ($file in Get-ChildItem -LiteralPath $logs.FullName -Force) {
            if ($file.PSIsContainer -or ($file.Attributes -band [IO.FileAttributes]::ReparsePoint) -or
                $file.Name -cnotmatch '^eefn?\.log(\.1)?$') { throw 'Unexpected hosted log folder contents' }
        }
    }
    foreach ($file in Get-ChildItem -LiteralPath $Directory -Force | Where-Object { $_.Name -cne 'logs' }) {
        if ($file.PSIsContainer -or ($file.Attributes -band [IO.FileAttributes]::ReparsePoint) -or -not $allowed.Contains($file.Name)) { throw 'Unexpected hosted runtime contents' }
    }
    $guard=Get-Item -LiteralPath (Join-Path $Directory '.package-use.lock') -Force
    if ($guard.Length -ne 0) { throw 'Unexpected hosted package-use guard contents' }
    if ((Get-FileHash -LiteralPath (Join-Path $Directory 'application-build.json') -Algorithm SHA256).Hash.ToLowerInvariant() -cne $ManifestHash) { throw 'Hosted runtime manifest changed' }
}
Assert-HostedRuntimeInventory -Directory $runtimeDir -Manifest $manifest -ManifestHash $manifestHash
$after=& $checker -ApplicationBuildDir $binaryDir -ExpectedSourceCommit $source -ExpectedVersion $version
if ((Get-FileHash -LiteralPath (Join-Path $binaryDir 'application-build.json') -Algorithm SHA256).Hash.ToLowerInvariant() -cne $manifestHash) { throw 'Application manifest changed during fixture' }
$dirty=@(& git -C $workspace status --porcelain)
if ($LASTEXITCODE -ne 0 -or $dirty.Count -or (& git -C $workspace rev-parse HEAD).Trim() -cne $source) { throw 'Source changed during hosted fixture' }
$inputs=@(foreach ($path in $sourcePaths) {
    [ordered]@{path=$path;sha256=(Get-FileHash -LiteralPath (Join-Path $workspace $path) -Algorithm SHA256).Hash.ToLowerInvariant()}
})
$proof=[ordered]@{
    schema_version=1;report_type=$reportType;passed=$true;source_commit=$source;fixture_kind=$FixtureKind
    fixture=('tools/'+$fixtureFile);fixture_sha256=$fixtureHash;source_inputs=$inputs
    manifest_sha256=$manifestHash;files=$after.files;build_selection=$after.build_selection
    artifact_directory_unchanged=$true;runtime_package_use_guard_retained=$true
    exact_checked_in_fixture=$true;logical_nodes=$logicalNodes;one_original_finite_grant=$finiteGrant;model_free=$true
    policy_commands_verified=($FixtureKind -ceq 'interpreter-policies')
    models_started=$false;fixture_inventory_requests=0;owned_application_processes_remaining=0
    result_sha256=(Get-FileHash -LiteralPath $resultFile -Algorithm SHA256).Hash.ToLowerInvariant()
    local_binary_downloads_required=$false;normal_defender_scan_accepted=$false
    physical_two_pc=$false;installer_acceptance=$false;model_quality_accepted=$false;stable_release_accepted=$false
}
[IO.File]::WriteAllText((Join-Path $proofDir 'results.json'),($proof | ConvertTo-Json -Depth 8),[Text.UTF8Encoding]::new($false))
# Publish only this bounded metadata. Credentials, private reports and native
# command logs remain in runner-local files and are not application artifacts.
Write-Output ($proofPrefix+($proof | ConvertTo-Json -Depth 8 -Compress))
