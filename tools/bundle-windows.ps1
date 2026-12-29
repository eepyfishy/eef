[CmdletBinding()]
param(
    [string]$BundleDir,
    [string]$ReleaseDir = "release",
    [string]$StagingBase,
    [string]$ApplicationBuildDir,
    [switch]$SkipTests,
    [switch]$SkipOptionalPythonPackages,
    [switch]$KeepBuildArtifacts,
    [switch]$KeepToolchain,
    [switch]$KeepBundle,
    [switch]$RequireSigning,
    [switch]$AllowPrerelease,
    [string]$SignToolPath,
    [string]$CertificateThumbprint,
    [string]$TimestampUrl,
    [string]$RepairSourceTemplate,
    [string]$RepairArtifactTemplate
)

function New-SelfExtractingInstaller {
    param(
        [Parameter(Mandatory)][string]$Stub,
        [Parameter(Mandatory)][string]$Payload,
        [Parameter(Mandatory)][string]$Output
    )
    Copy-Item -LiteralPath $Stub -Destination $Output
    $payloadLength = (Get-Item -LiteralPath $Payload).Length
    $outputStream = [IO.File]::Open($Output, [IO.FileMode]::Append, [IO.FileAccess]::Write, [IO.FileShare]::None)
    try {
        $payloadStream = [IO.File]::OpenRead($Payload)
        try { $payloadStream.CopyTo($outputStream) } finally { $payloadStream.Dispose() }
        $lengthBytes = [BitConverter]::GetBytes([uint64]$payloadLength)
        $outputStream.Write($lengthBytes, 0, $lengthBytes.Length)
        $magic = [Text.Encoding]::ASCII.GetBytes("EEFINST1")
        $outputStream.Write($magic, 0, $magic.Length)
        $outputStream.Flush($true)
    } finally {
        $outputStream.Dispose()
    }
}

function Write-Utf8NoBom {
    param(
        [Parameter(Mandatory)][string]$Path,
        [Parameter(Mandatory)][string]$Content
    )
    [IO.File]::WriteAllText($Path, $Content, [Text.UTF8Encoding]::new($false))
}

function Get-BundleReleaseDirectory {
    param(
        [Parameter(Mandatory)][string]$CargoPath,
        [Parameter(Mandatory)][string]$Workspace
    )
    Push-Location -LiteralPath $Workspace
    try {
        # Cargo resolves CARGO_TARGET_DIR and build.target-dir configuration.
        # Reading workspace/target instead could package an older executable.
        $metadataText = & $CargoPath metadata --no-deps --format-version 1 --locked --offline
        if ($LASTEXITCODE -ne 0) { throw "Cargo metadata failed, exit $LASTEXITCODE" }
        $metadata = ($metadataText | Out-String) | ConvertFrom-Json
        $target = $metadata.target_directory
        if ($target -isnot [string] -or [string]::IsNullOrWhiteSpace($target) -or -not [IO.Path]::IsPathRooted($target)) {
            throw 'Cargo metadata must report an absolute target_directory'
        }
        return Join-Path ([IO.Path]::GetFullPath($target)) 'release'
    } finally {
        Pop-Location
    }
}

function Invoke-RequiredBundleProbe {
    param(
        [Parameter(Mandatory)][string]$Executable,
        [Parameter(Mandatory)][string[]]$Arguments,
        [string]$ExpectedOutput
    )
    # Force Windows PowerShell to wait for applications that use the Windows
    # subsystem and capture their output before reading the native exit code.
    $output = & $Executable @Arguments | Out-String
    if ($LASTEXITCODE -ne 0) {
        throw "Bundle probe failed for $(Split-Path -Leaf $Executable), exit $LASTEXITCODE"
    }
    if ($PSBoundParameters.ContainsKey('ExpectedOutput') -and $output.Trim() -cne $ExpectedOutput) {
        throw "Unexpected bundle probe output for $(Split-Path -Leaf $Executable). Expected '$ExpectedOutput'"
    }
}

$ErrorActionPreference = "Stop"
. (Join-Path $PSScriptRoot 'bundle-staging.ps1')
$workspace = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot ".."))
$versionMatch = Select-String -LiteralPath (Join-Path $workspace 'Cargo.toml') -Pattern '^version = "([0-9]+\.[0-9]+\.[0-9]+(?:-(?:alpha|beta|rc)\.[0-9]+)?)"$'
if ($versionMatch.Count -ne 1) { throw 'Workspace must declare one semantic release version' }
$version = $versionMatch.Matches[0].Groups[1].Value
if ($version.Contains('-') -and -not $AllowPrerelease) { throw 'Use -AllowPrerelease explicitly to package an alpha, beta or release candidate' }
$repairHintScript = Join-Path $PSScriptRoot 'new-repair-source-hint.ps1'
$repairDescriptorScript = Join-Path $PSScriptRoot 'new-repair-source.ps1'
if ([bool]$RepairSourceTemplate -ne [bool]$RepairArtifactTemplate) {
    throw 'RepairSourceTemplate and RepairArtifactTemplate must be supplied together'
}
$repairArtifactUrls = @{}
if ($RepairSourceTemplate) {
    foreach ($product in @('eef','eefn')) {
        # Validate publisher input before toolchain/runtime downloads or builds.
        & $repairHintScript -Product $product -Version $version -ManifestTemplate $RepairSourceTemplate -ResolveOnly | Out-Null
        $repairArtifactUrls[$product] = & $repairHintScript -Product $product -Version $version -ManifestTemplate $RepairArtifactTemplate -ResolveOnly
    }
}
if (-not $BundleDir) { $BundleDir = "bundle\eef-windows-x86_64-v$version" }
$validation = Join-Path $workspace ".validation\v$version"
$scanScript = Join-Path $PSScriptRoot 'scan-windows.ps1'
$signScript = Join-Path $PSScriptRoot 'sign-windows.ps1'
$signing = [bool]($CertificateThumbprint -or $SignToolPath -or $TimestampUrl)
if ($RequireSigning -and -not $signing) { throw 'Signing is required but no credential was explicitly selected' }
if ($signing) {
    if (-not $CertificateThumbprint -or -not $SignToolPath -or -not $TimestampUrl) {
        throw 'Signing requires SignToolPath, CertificateThumbprint and TimestampUrl together'
    }
    & $signScript -SignToolPath $SignToolPath -CertificateThumbprint $CertificateThumbprint -TimestampUrl $TimestampUrl -ValidateOnly
}
$sourceCommit = (& git -C $workspace rev-parse HEAD).Trim()
$sourceDirty = -not [string]::IsNullOrWhiteSpace((& git -C $workspace status --porcelain | Out-String))
$applicationBuild = $null
$rustup = Join-Path $env:USERPROFILE ".cargo\bin\rustup.exe"
if ($ApplicationBuildDir) {
    if ($sourceDirty) { throw 'Prebuilt applications require a clean source checkout' }
    $releaseBuild = (Resolve-Path -LiteralPath $ApplicationBuildDir).Path
    $applicationBuild = & (Join-Path $PSScriptRoot 'check-windows-application-build.ps1') -ApplicationBuildDir $releaseBuild -ExpectedSourceCommit $sourceCommit -ExpectedVersion $version
    if (-not $SkipTests) { throw 'Prebuilt applications require -SkipTests and separate exact-source core verification' }
} else {
    if (-not (Test-Path -LiteralPath $rustup)) { throw "rustup.exe was not found; install Rust with rustup first" }
    $cargo = (& $rustup which --toolchain stable-x86_64-pc-windows-gnullvm cargo).Trim()
    if (-not (Test-Path -LiteralPath $cargo)) { throw "cargo.exe was not found in the gnullvm toolchain" }
    $releaseBuild = Get-BundleReleaseDirectory -CargoPath $cargo -Workspace $workspace
}
$bundle = if ([IO.Path]::IsPathRooted($BundleDir)) {
    [IO.Path]::GetFullPath($BundleDir)
} else {
    [IO.Path]::GetFullPath((Join-Path $workspace $BundleDir))
}
$workspacePrefix = $workspace.TrimEnd('\') + '\'
if (-not $bundle.StartsWith($workspacePrefix, [StringComparison]::OrdinalIgnoreCase)) {
    throw "BundleDir must be inside $workspace"
}
if (Test-Path -LiteralPath $bundle) {
    throw "Bundle directory already exists: $bundle"
}
$release = if ([IO.Path]::IsPathRooted($ReleaseDir)) {
    [IO.Path]::GetFullPath($ReleaseDir)
} else {
    [IO.Path]::GetFullPath((Join-Path $workspace $ReleaseDir))
}
if (-not ($release.TrimEnd('\') + '\').StartsWith($workspacePrefix, [StringComparison]::OrdinalIgnoreCase)) {
    throw "ReleaseDir must be inside $workspace"
}
$eefRelease = Join-Path $release "eef-installer.exe"
$eefnRelease = Join-Path $release "eefn-installer.exe"
if ($RepairSourceTemplate) {
    foreach ($product in @('eef','eefn')) {
        if (Test-Path -LiteralPath (Join-Path $release "$product-repair.json")) {
            throw 'Repair metadata already exists. Choose a new ReleaseDir; existing metadata is never overwritten'
        }
    }
}
foreach ($installer in @($eefRelease, $eefnRelease)) {
    if (Test-Path -LiteralPath $installer) { throw "Release installer already exists: $installer" }
}
# Validate before downloads/builds; actual staging ownership starts at packaging.
Get-BundleStagingPath -Workspace $workspace -StagingBase $StagingBase | Out-Null
$packageStaging = $null

$driveName = [IO.Path]::GetPathRoot($bundle).TrimEnd('\').TrimEnd(':')
$freeBytes = (Get-PSDrive -Name $driveName).Free
Write-Host "Free disk space: $([math]::Round($freeBytes / 1GB, 2)) GB. No reserved free-space floor."

$tooling = Join-Path $workspace ".tooling"
$llvmName = "llvm-mingw-20260616-ucrt-x86_64"
$llvm = Join-Path $tooling $llvmName
$llvmZip = Join-Path $tooling "llvm-mingw.zip"
$llvmUrl = "https://github.com/mstorsjo/llvm-mingw/releases/download/20260616/llvm-mingw-20260616-ucrt-x86_64.zip"
$llvmSha256 = "b9b68a4d276e16fa25802aaba458e4638f64b3884c290aaccdc2d87083b6ca35"
if ($applicationBuild -and ($applicationBuild.compiler_source.url -cne $llvmUrl -or $applicationBuild.compiler_source.sha256 -cne $llvmSha256)) { throw 'Application compiler provenance differs from the production bundler' }
$downloadedToolchain = $false
$bundleCreated = $false
$buildSucceeded = $false

try {
    if ($applicationBuild) {
        # Preserve the verified input, including when package signing is used.
        # Copies belong to the same guarded staging owner as the role payloads.
        $packageStaging = New-BundleStaging -Workspace $workspace -StagingBase $StagingBase
        $applicationCopy = Join-Path $packageStaging.path 'applications'
        New-Item -ItemType Directory -Path $applicationCopy | Out-Null
        foreach ($entry in $applicationBuild.files) { Copy-Item -LiteralPath (Join-Path $releaseBuild $entry.name) -Destination $applicationCopy }
        Copy-Item -LiteralPath (Join-Path $releaseBuild 'application-build.json') -Destination $applicationCopy
        $releaseBuild = $applicationCopy
        $applicationBuild = & (Join-Path $PSScriptRoot 'check-windows-application-build.ps1') -ApplicationBuildDir $releaseBuild -ExpectedSourceCommit $sourceCommit -ExpectedVersion $version
    }
    if (-not $applicationBuild) {
        if (-not (Test-Path -LiteralPath (Join-Path $llvm "bin\clang.exe"))) {
            New-Item -ItemType Directory -Path $tooling -Force | Out-Null
            Invoke-WebRequest -Uri $llvmUrl -OutFile $llvmZip -UseBasicParsing
            $actual = (Get-FileHash -LiteralPath $llvmZip -Algorithm SHA256).Hash.ToLowerInvariant()
            if ($actual -ne $llvmSha256) { throw "LLVM-MinGW checksum mismatch" }
            Expand-Archive -LiteralPath $llvmZip -DestinationPath $tooling
            Remove-Item -LiteralPath $llvmZip
            $downloadedToolchain = $true
        }

        $rustBin = Split-Path -Parent $cargo
        $env:PATH = "$rustBin;$(Join-Path $llvm 'bin');$env:PATH"
        $env:CC = Join-Path $llvm "bin\x86_64-w64-mingw32-clang.exe"
        $env:CXX = Join-Path $llvm "bin\x86_64-w64-mingw32-clang++.exe"
        $env:AR = Join-Path $llvm "bin\llvm-ar.exe"

        Push-Location $workspace
        try {
            if (-not $SkipTests) {
                & $cargo test --workspace --all-targets --locked
                if ($LASTEXITCODE -ne 0) { throw "Rust tests failed" }
            }
            & $cargo build --workspace --release --locked
            if ($LASTEXITCODE -ne 0) { throw "Rust release build failed" }
            $savedRustFlags = $env:RUSTFLAGS
            try {
                $env:RUSTFLAGS = (($savedRustFlags, "-A linker-messages -C target-feature=+crt-static") -join " ").Trim()
                & $cargo build --release -p eef-installer-stub --locked
                if ($LASTEXITCODE -ne 0) { throw "Static installer stub build failed" }
                & $cargo build --release --locked --manifest-path crates/eef-connect/Cargo.toml --target-dir (Join-Path $releaseBuild '../eef-connect')
                if ($LASTEXITCODE -ne 0) { throw "Connect helper build failed" }
                Copy-Item -LiteralPath (Join-Path $releaseBuild '../eef-connect/release/eef-connect.exe') -Destination $releaseBuild
            } finally {
                $env:RUSTFLAGS = $savedRustFlags
            }
        } finally {
            Pop-Location
        }
    }
    $runtimeDirectory = if ($applicationBuild) { $releaseBuild } else { Join-Path $llvm 'bin' }
    & (Join-Path $PSScriptRoot 'check-windows-app-metadata.ps1') -BinaryDir $releaseBuild -Version $version
    if ($signing) {
        & $signScript -SignToolPath $SignToolPath -CertificateThumbprint $CertificateThumbprint -TimestampUrl $TimestampUrl -Path @(
            (Join-Path $releaseBuild 'eef.exe'), (Join-Path $releaseBuild 'eefn.exe'), (Join-Path $releaseBuild 'eef-tray.exe'), (Join-Path $releaseBuild 'eef-connect.exe')
        )
    }
    foreach ($binary in @('eef.exe', 'eefn.exe', 'eef-tray.exe', 'eef-connect.exe', 'eef-installer-stub.exe')) {
        & $scanScript -Path (Join-Path $releaseBuild $binary) -ReportPath (Join-Path $validation "$binary.scan.json")
    }

    $freeBytes = (Get-PSDrive -Name $driveName).Free

    New-Item -ItemType Directory -Path $bundle | Out-Null
    $bundleCreated = $true
    New-Item -ItemType Directory -Path (Join-Path $bundle "config") | Out-Null
    New-Item -ItemType Directory -Path (Join-Path $bundle "python\plugins") | Out-Null
    Copy-Item -LiteralPath (Join-Path $releaseBuild 'eef.exe') -Destination $bundle
    Copy-Item -LiteralPath (Join-Path $releaseBuild 'eefn.exe') -Destination $bundle
    Copy-Item -LiteralPath (Join-Path $releaseBuild 'eef-tray.exe') -Destination $bundle
    Copy-Item -LiteralPath (Join-Path $workspace "config\default_identity.yaml") -Destination (Join-Path $bundle "config")
    Copy-Item -LiteralPath (Join-Path $workspace "config\node.example.json") -Destination (Join-Path $bundle "config")
    Copy-Item -LiteralPath (Join-Path $workspace "config\python_plugins.example.yaml") -Destination (Join-Path $bundle "config")
    Copy-Item -Path (Join-Path $workspace "python\plugins\*.py") -Destination (Join-Path $bundle "python\plugins")
    Copy-Item -LiteralPath (Join-Path $workspace "python\eef_plugin_host.py") -Destination (Join-Path $bundle "python")
    Copy-Item -LiteralPath (Join-Path $workspace "tools\BUNDLE_README.txt") -Destination (Join-Path $bundle "README.txt")

    foreach ($runtimeDll in @("libunwind.dll", "libc++.dll", "libwinpthread-1.dll")) {
        $source = Join-Path $runtimeDirectory $runtimeDll
        if (Test-Path -LiteralPath $source) { Copy-Item -LiteralPath $source -Destination $bundle }
    }

    New-Item -ItemType Directory -Path $tooling -Force | Out-Null
    $pythonVersion = '3.11.9'
    $pythonZip = Join-Path $tooling "python-$pythonVersion-embeddable-amd64.zip"
    $pythonUrl = "https://www.python.org/ftp/python/$pythonVersion/python-$pythonVersion-embeddable-amd64.zip"
    $pythonSha256 = "33b448f95fecb7c6f802157dbd5e6b40a2ad9bfc8b95ca634a06ba4073ad1ac0"
    Invoke-WebRequest -Uri $pythonUrl -OutFile $pythonZip -UseBasicParsing
    $actual = (Get-FileHash -LiteralPath $pythonZip -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($actual -ne $pythonSha256) { throw "CPython checksum mismatch" }
    & $scanScript -Path $pythonZip -ReportPath (Join-Path $validation 'cpython-scan.json')
    Expand-Archive -LiteralPath $pythonZip -DestinationPath (Join-Path $bundle "python")
    Remove-Item -LiteralPath $pythonZip

    # CPython's DLL loader also needs extended import paths for dependencies of
    # bundled extensions in deep folders. This adds no host/environment paths.
    Copy-Item -LiteralPath (Join-Path $workspace 'python/bundled_sitecustomize.py') -Destination (Join-Path $bundle 'python/sitecustomize.py')

    $pth = Join-Path $bundle "python\python311._pth"
    @("python311.zip", ".", "Lib\site-packages", "import site") | Set-Content -LiteralPath $pth -Encoding ASCII
    if (-not $SkipOptionalPythonPackages) {
        $systemPython = (Get-Command python.exe -ErrorAction Stop).Source
        $sitePackages = Join-Path $bundle "python\Lib\site-packages"
        $pythonReport = Join-Path $validation 'python-install-report.json'
        & $systemPython -m pip --isolated install --disable-pip-version-check --no-cache-dir --no-compile --index-url https://pypi.org/simple --require-hashes --report $pythonReport --target $sitePackages -r (Join-Path $workspace 'python\requirements-windows.lock')
        if ($LASTEXITCODE -ne 0) { throw "Python package installation failed" }
        $pythonPackages = @((Get-Content -Raw -LiteralPath $pythonReport | ConvertFrom-Json).install | ForEach-Object {
            [ordered]@{name=$_.metadata.name;version=$_.metadata.version;source=$_.download_info.url;sha256=$_.download_info.archive_info.hashes.sha256}
        })
    }

    $llamaZip = Join-Path $tooling "llama-b10621-bin-win-cpu-x64.zip"
    $llamaUrl = "https://github.com/ggml-org/llama.cpp/releases/download/b10621/llama-b10621-bin-win-cpu-x64.zip"
    $llamaSha256 = "0e8b65e650e369f70f8307d890508886f171ef4fb00facccddd4a1b7ffdaca51"
    $llamaTools = Join-Path $bundle "tools"
    Invoke-WebRequest -Uri $llamaUrl -OutFile $llamaZip -UseBasicParsing
    $actual = (Get-FileHash -LiteralPath $llamaZip -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($actual -ne $llamaSha256) { throw "llama.cpp checksum mismatch" }
    & $scanScript -Path $llamaZip -ReportPath (Join-Path $validation 'llamacpp-scan.json')
    Expand-Archive -LiteralPath $llamaZip -DestinationPath $llamaTools
    Remove-Item -LiteralPath $llamaZip
    Copy-Item -LiteralPath (Join-Path $workspace "licenses\llama.cpp-LICENSE") -Destination (Join-Path $llamaTools "LICENSE-llama.cpp")

    $manifest = [ordered]@{
        name = "eef"
        version = $version
        architecture = "x86_64-windows"
        core_runtime = "rust"
        python = "$pythonVersion-embedded"
        built_at_utc = [DateTime]::UtcNow.ToString("o")
    }
    Write-Utf8NoBom -Path (Join-Path $bundle "bundle.json") -Content ($manifest | ConvertTo-Json)
    & $scanScript -Path $bundle -ReportPath (Join-Path $validation 'unpacked-bundle-scan.json')
    if ($null -eq $packageStaging) { $packageStaging = New-BundleStaging -Workspace $workspace -StagingBase $StagingBase }
    $packageRoot = $packageStaging.path
    Write-Host "Temporary package staging: $packageRoot"
    $eefPackage = Join-Path $packageRoot "eef"
    $eefnPackage = Join-Path $packageRoot "eefn"
    foreach ($package in @($eefPackage, $eefnPackage)) {
        New-Item -ItemType Directory -Path $package -Force | Out-Null
        Copy-Item -LiteralPath (Join-Path $bundle "python") -Destination $package -Recurse
        Copy-Item -LiteralPath (Join-Path $workspace "LICENSE") -Destination $package
        Copy-Item -LiteralPath (Join-Path $workspace "docs\TWO_PC_TEST.md") -Destination $package
        foreach ($runtimeDll in @("libunwind.dll", "libc++.dll", "libwinpthread-1.dll")) {
            $source = Join-Path $bundle $runtimeDll
            if (Test-Path -LiteralPath $source) { Copy-Item -LiteralPath $source -Destination $package }
        }
    }

    $eefSitePackages = Join-Path $eefPackage "python\Lib\site-packages"
    if (Test-Path -LiteralPath $eefSitePackages) {
        $resolvedSitePackages = (Resolve-Path -LiteralPath $eefSitePackages).Path
        if (-not $resolvedSitePackages.StartsWith((Resolve-Path -LiteralPath $eefPackage).Path + '\', [StringComparison]::OrdinalIgnoreCase)) {
            throw "Unsafe eef package site-packages path"
        }
        Remove-Item -LiteralPath $resolvedSitePackages -Recurse
    }

    if (-not $SkipOptionalPythonPackages) {
        # Keep the stock wheel intact. This small bundle-local Python module
        # supplies the same two APIs without pywin32's truncated native buffer.
        Copy-Item -LiteralPath (Join-Path $workspace 'python/bundled_win32sysloader.py') -Destination (Join-Path $eefnPackage 'python/_win32sysloader.py')
    }

    Copy-Item -LiteralPath (Join-Path $bundle "eef.exe") -Destination $eefPackage
    Copy-Item -LiteralPath (Join-Path $bundle "eef-tray.exe") -Destination $eefPackage
    Copy-Item -LiteralPath (Join-Path $workspace "tools\README-coordinator.txt") -Destination (Join-Path $eefPackage "README.txt")
    # Shipped dashboard module templates. The coordinator copies each into its
    # data\ui-modules folder on start, never over an owner-changed copy.
    New-Item -ItemType Directory -Path (Join-Path $eefPackage "modules") | Out-Null
    foreach ($dashboard in "eef.dashboard", "eef.workbench") {
        Copy-Item -LiteralPath (Join-Path $workspace "modules\$dashboard") -Destination (Join-Path $eefPackage "modules") -Recurse
    }
    New-Item -ItemType Directory -Path (Join-Path $eefPackage "config") | Out-Null
    Copy-Item -LiteralPath (Join-Path $workspace "config\default_identity.yaml") -Destination (Join-Path $eefPackage "config")
    Write-Utf8NoBom -Path (Join-Path $eefPackage "bundle.json") -Content (([ordered]@{name="eef";version=$version;architecture="x86_64-windows";runtime="rust";python="$pythonVersion-embedded"}) | ConvertTo-Json)

    Copy-Item -LiteralPath (Join-Path $bundle "eefn.exe") -Destination $eefnPackage
    Copy-Item -LiteralPath (Join-Path $bundle "eef-tray.exe") -Destination $eefnPackage
    Copy-Item -LiteralPath (Join-Path $workspace "tools\README-node.txt") -Destination (Join-Path $eefnPackage "README.txt")
    Copy-Item -LiteralPath (Join-Path $workspace "config\node.example.json") -Destination (Join-Path $eefnPackage "config.json")
    $nodeTools = Join-Path $eefnPackage 'tools'
    New-Item -ItemType Directory -Path $nodeTools | Out-Null
    # Only the inference server and its libraries are used by eefn. Do not ship
    # unrelated upstream benchmark, conversion, training, or command-line tools.
    Get-ChildItem -LiteralPath $llamaTools -File | Where-Object { $_.Name -eq 'llama-server.exe' -or $_.Extension -eq '.dll' -or $_.Name -like 'LICENSE*' } | ForEach-Object {
        Copy-Item -LiteralPath $_.FullName -Destination $nodeTools
    }
    if (-not (Test-Path -LiteralPath (Join-Path $nodeTools 'llama-server.exe'))) { throw 'llama-server.exe is missing from the verified runtime' }
    Write-Utf8NoBom -Path (Join-Path $eefnPackage "bundle.json") -Content (([ordered]@{name="eefn";version=$version;architecture="x86_64-windows";runtime="rust";python_module="eef.python-$pythonVersion";llamacpp="b10621";models_included=$false}) | ConvertTo-Json)

    # The Python runtime as an eef.python module archive, released beside the
    # installers. Its SHA-256 is pinned in module-pins.json inside the eef node
    # package, before that package's file inventory is written. Plugins and the
    # plugin host stay in the package; the archive holds only the runtime.
    New-Item -ItemType Directory -Path $release -Force | Out-Null
    $pythonModuleName = "eef.python-$pythonVersion-module.zip"
    $pythonModule = Join-Path $release $pythonModuleName
    $moduleStaging = Join-Path $packageRoot 'module-eef.python'
    New-Item -ItemType Directory -Path $moduleStaging | Out-Null
    Copy-Item -LiteralPath (Join-Path $eefnPackage 'python') -Destination $moduleStaging -Recurse
    Remove-Item -LiteralPath (Join-Path $moduleStaging 'python\plugins') -Recurse -ErrorAction SilentlyContinue
    Remove-Item -LiteralPath (Join-Path $moduleStaging 'python\eef_plugin_host.py') -ErrorAction SilentlyContinue
    Write-Utf8NoBom -Path (Join-Path $moduleStaging 'module.json') -Content (([ordered]@{schema_version=1;id='eef.python';version=$pythonVersion;kind='runtime';description="Python $pythonVersion runtime and packages for eef node plugins";min_engine=$version}) | ConvertTo-Json)
    if (Test-Path -LiteralPath $pythonModule) { Remove-Item -LiteralPath $pythonModule }
    Compress-Archive -Path (Join-Path $moduleStaging '*') -DestinationPath $pythonModule -CompressionLevel Optimal
    $pythonModuleSha256 = (Get-FileHash -LiteralPath $pythonModule -Algorithm SHA256).Hash.ToLowerInvariant()
    # The connect helper comes inside the package: eefn adds the modules in
    # shipped-modules on its first start, turned on (docs/MODULES.md).
    $shipped = Join-Path $eefnPackage 'shipped-modules'
    New-Item -ItemType Directory -Path $shipped | Out-Null
    $connectText = & node (Join-Path $PSScriptRoot 'build-connect-module.mjs') (Join-Path $releaseBuild 'eef-connect.exe') (Join-Path $shipped 'eef.connect-module.zip')
    if ($LASTEXITCODE -ne 0) { throw 'The eef.connect module archive was not built' }
    $connectModule = $connectText | ConvertFrom-Json
    Write-Utf8NoBom -Path (Join-Path $eefnPackage 'module-pins.json') -Content (([ordered]@{schema_version=1;modules=[ordered]@{'eef.python'=[ordered]@{version=$pythonVersion;sha256=$pythonModuleSha256};'eef.connect'=[ordered]@{version=$connectModule.version;sha256=$connectModule.sha256}}}) | ConvertTo-Json -Depth 4)
    # Modules that can be downloaded on request, such as the graphics-card builds.
    # This version's own Python module is one of them; it is released beside the
    # installers.
    $index = Get-Content -LiteralPath (Join-Path $workspace 'config\module-index.json') -Raw | ConvertFrom-Json
    $index.body.modules = @($index.body.modules) + [pscustomobject][ordered]@{
        id = 'eef.python'; version = $pythonVersion; kind = 'runtime'
        description = "Python $pythonVersion for the camera, sound and input parts of eef"
        min_engine = '0.5.0'; requires = @(); permissions = @(); archive = $pythonModuleName
        sha256 = $pythonModuleSha256; size_bytes = (Get-Item -LiteralPath $pythonModule).Length
        url = "https://github.com/eepyfishy/eef/releases/download/v$version/$pythonModuleName"
    }
    Write-Utf8NoBom -Path (Join-Path $eefnPackage 'module-index.json') -Content ($index | ConvertTo-Json -Depth 8)
    & $scanScript -Path $pythonModule -ReportPath (Join-Path $validation "$pythonModuleName.scan.json")
    Write-Host "Python module archive $pythonModuleName sha256 $pythonModuleSha256"
    # A fresh eef node is core-only: the runtime ships only as that module.
    # The package keeps the eef node's own plugin files under python/.
    Get-ChildItem -LiteralPath (Join-Path $eefnPackage 'python') -Force |
        Where-Object { $_.Name -cne 'plugins' -and $_.Name -cne 'eef_plugin_host.py' } |
        Remove-Item -Recurse -Force
    if (Test-Path -LiteralPath (Join-Path $eefnPackage 'python\python.exe')) { throw 'The eef node package still holds the Python runtime' }

    foreach ($package in @($eefPackage, $eefnPackage)) {
        $product = Split-Path -Leaf $package
        # The eef node's Python is probed in the module archive's files.
        $python = if ($product -eq 'eefn') { Join-Path $moduleStaging 'python\python.exe' } else { Join-Path $package 'python\python.exe' }
        $toolchainPath = $env:PATH
        Push-Location -LiteralPath $package
        try {
            # Exercise the role payload using only its own files and Windows DLLs.
            $env:PATH = Join-Path $env:SystemRoot 'System32'
            Invoke-RequiredBundleProbe -Executable (Join-Path $package "$product.exe") -Arguments @('--version') -ExpectedOutput "$product $version"
            Invoke-RequiredBundleProbe -Executable $python -Arguments @('-I', '-B', '-c', 'import sys; print(sys.version.split()[0])') -ExpectedOutput $pythonVersion
            if ($product -eq 'eefn' -and -not $SkipOptionalPythonPackages) {
                Invoke-RequiredBundleProbe -Executable $python -Arguments @('-I', '-B', '-c', "import PIL.Image, pyautogui, sounddevice, soundfile, cv2, pyttsx3, win32api, pythoncom, pywintypes, os, sys, _win32sysloader; assert os.path.samefile(_win32sysloader.__file__, os.path.join(os.path.dirname(sys.executable), '_win32sysloader.py'))")
            }
        } finally {
            $env:PATH = $toolchainPath
            Pop-Location
        }
        Write-Host "Bundle startup probes passed for $product $version"

        # Inventory only immutable payload files, including after import checks.
        & (Join-Path $PSScriptRoot 'assert-python-payload.ps1') -PythonDirectory (Join-Path $package 'python') | Out-Null
        if ($product -eq 'eefn') { & (Join-Path $PSScriptRoot 'assert-python-payload.ps1') -PythonDirectory (Join-Path $moduleStaging 'python') | Out-Null }
        if ($RepairSourceTemplate) {
            & $repairHintScript -Product $product -Version $version -ManifestTemplate $RepairSourceTemplate -Output (Join-Path $package "$product.repair-source.json")
        }
        $provenance = [ordered]@{
            version=$version; source_commit=$sourceCommit; source_dirty=$sourceDirty
            rust_version=$(if ($applicationBuild) { $applicationBuild.rust_version } else { ((& $rustup run stable-x86_64-pc-windows-gnullvm rustc --version) | Out-String).Trim() })
            sources=@(
                [ordered]@{name='CPython';url=$pythonUrl;sha256=$pythonSha256},
                [ordered]@{name='LLVM-MinGW';url=$llvmUrl;sha256=$llvmSha256}
            )
            python_packages=@()
        }
        if ($applicationBuild) {
            $provenance['application_build'] = [ordered]@{schema_version=$applicationBuild.schema_version;toolchain=$applicationBuild.toolchain;manifest_sha256=(Get-FileHash -LiteralPath (Join-Path $releaseBuild 'application-build.json') -Algorithm SHA256).Hash.ToLowerInvariant()}
        }
        if ($package -eq $eefnPackage) {
            $provenance.sources += [ordered]@{name='llama.cpp';url=$llamaUrl;sha256=$llamaSha256}
            if (-not $SkipOptionalPythonPackages) { $provenance.python_packages=$pythonPackages }
        }
        Write-Utf8NoBom -Path (Join-Path $package 'provenance.json') -Content ($provenance | ConvertTo-Json -Depth 8)
        $inventory = @(Get-ChildItem -LiteralPath $package -Recurse -File | Sort-Object FullName | ForEach-Object {
            [ordered]@{path=$_.FullName.Substring($package.Length+1).Replace('\','/');bytes=$_.Length;sha256=(Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash.ToLowerInvariant()}
        })
        Write-Utf8NoBom -Path (Join-Path $package 'files.sha256.json') -Content (ConvertTo-Json -InputObject $inventory -Depth 4)
    }

    New-Item -ItemType Directory -Path $release -Force | Out-Null
    $eefPayload = Join-Path $packageRoot "eef-payload.zip"
    $eefnPayload = Join-Path $packageRoot "eefn-payload.zip"
    Compress-Archive -Path (Join-Path $eefPackage "*") -DestinationPath $eefPayload -CompressionLevel Optimal
    Compress-Archive -Path (Join-Path $eefnPackage "*") -DestinationPath $eefnPayload -CompressionLevel Optimal
    $installerStub = Join-Path $releaseBuild 'eef-installer-stub.exe'
    New-SelfExtractingInstaller -Stub $installerStub -Payload $eefPayload -Output $eefRelease
    New-SelfExtractingInstaller -Stub $installerStub -Payload $eefnPayload -Output $eefnRelease
    if ($signing) {
        & $signScript -SignToolPath $SignToolPath -CertificateThumbprint $CertificateThumbprint -TimestampUrl $TimestampUrl -Path @($eefRelease, $eefnRelease)
    }
    foreach ($installer in @($eefRelease, $eefnRelease)) {
        & $scanScript -Path $installer -ReportPath (Join-Path $validation ((Split-Path -Leaf $installer) + '.scan.json'))
    }
    & (Join-Path $PSScriptRoot 'check-windows-release-assets.ps1') -ReleaseDir $release -ScanReportDir $validation | Out-Null
    if ($RepairSourceTemplate) {
        foreach ($product in @('eef','eefn')) {
            $package = if ($product -eq 'eef') { $eefPackage } else { $eefnPackage }
            $artifact = if ($product -eq 'eef') { $eefRelease } else { $eefnRelease }
            # Final artifact hashes follow signing/scanning. Publish these small
            # sidecars at the hint URLs only after the entire build succeeds.
            & $repairDescriptorScript -Product $product -Version $version -Executable (Join-Path $package "$product.exe") -Artifact $artifact -ArtifactUrl $repairArtifactUrls[$product] -Output (Join-Path $release "$product-repair.json")
        }
    }
    Write-Host "Release installers created at $release"
    $freeBytes = (Get-PSDrive -Name $driveName).Free
    $buildSucceeded = $true
    Write-Host "Bundle created at $bundle"
} finally {
    if ($null -ne $packageStaging) { Remove-BundleStaging -Owner $packageStaging }
    if (-not $KeepBuildArtifacts -and -not $applicationBuild) {
        Push-Location $workspace
        try { & $cargo clean } finally { Pop-Location }
    }
    if ($downloadedToolchain -and -not $KeepToolchain -and (Test-Path -LiteralPath $llvm)) {
        $resolved = (Resolve-Path -LiteralPath $llvm).Path
        if ($resolved.StartsWith($workspacePrefix, [StringComparison]::OrdinalIgnoreCase)) {
            Remove-Item -LiteralPath $resolved -Recurse
        }
    }
    if (($buildSucceeded -and -not $KeepBundle) -or (-not $buildSucceeded -and $bundleCreated)) {
      if (Test-Path -LiteralPath $bundle) {
        $resolvedBundle = (Resolve-Path -LiteralPath $bundle).Path
        if ($resolvedBundle.StartsWith($workspacePrefix, [StringComparison]::OrdinalIgnoreCase)) {
            Remove-Item -LiteralPath $resolvedBundle -Recurse
        }
      }
    }
    if (-not $buildSucceeded) {
        foreach ($installer in @($eefRelease, $eefnRelease)) {
            if (Test-Path -LiteralPath $installer) {
                $resolvedInstaller = (Resolve-Path -LiteralPath $installer).Path
                if ($resolvedInstaller.StartsWith($workspacePrefix, [StringComparison]::OrdinalIgnoreCase)) {
                    Remove-Item -LiteralPath $resolvedInstaller
                }
            }
        }
    }
    if (Test-Path -LiteralPath $tooling) {
        if ((Get-ChildItem -LiteralPath $tooling -Force | Measure-Object).Count -eq 0) {
            Remove-Item -LiteralPath $tooling
        }
    }
}
