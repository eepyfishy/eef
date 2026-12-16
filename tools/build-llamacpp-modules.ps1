[CmdletBinding()]
param(
    # The oldest eef version the modules work with, such as 0.5.0-alpha.6.
    [Parameter(Mandatory)][string]$MinEngine,
    [string]$OutputDirectory = 'release/llamacpp-modules'
)

# Graphics-card llama.cpp builds as eef modules (docs/MODEL-BACKENDS.md):
# eef.llamacpp-vulkan, eef.llamacpp-cuda and eef.cuda-runtime. Each upstream
# archive is pinned by SHA-256, downloaded onto this machine only, checked and
# scanned, then repacked with a module.json at its root. Writes the archives
# and module-index-entries.json (id, version, sha256, size) for an index.
# Nothing is published.

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$build = 'b10621'
$moduleVersion = '0.10621.0'
$base = "https://github.com/ggml-org/llama.cpp/releases/download/$build"
$sources = @(
    [ordered]@{ id = 'eef.llamacpp-vulkan'; file = "llama-$build-bin-win-vulkan-x64.zip"; sha256 = '2672d85bf87c8280d94dee01eb6a86280046878f70a07d786a93637fa9081163'; requires = @(); description = "llama.cpp $build server for most graphics cards (Vulkan)" },
    [ordered]@{ id = 'eef.llamacpp-cuda'; file = "llama-$build-bin-win-cuda-12.4-x64.zip"; sha256 = '81c2ff62e14b549cd5c766ccdd5c61f09e821a171655c3047bdccfddc2d1a1e2'; requires = @('eef.cuda-runtime'); description = "llama.cpp $build server for NVIDIA graphics cards (CUDA 12.4)" },
    [ordered]@{ id = 'eef.cuda-runtime'; file = 'cudart-llama-bin-win-cuda-12.4-x64.zip'; sha256 = '8c79a9b226de4b3cacfd1f83d24f962d0773be79f1e7b75c6af4ded7e32ae1d6'; requires = @(); description = 'NVIDIA CUDA 12.4 libraries for the CUDA llama.cpp server' }
)
$scanScript = Join-Path $PSScriptRoot 'scan-windows.ps1'
$workspace = Split-Path -Parent $PSScriptRoot
$license = Join-Path $workspace 'licenses\llama.cpp-LICENSE'
$output = New-Item -ItemType Directory -Path $OutputDirectory -Force
$work = Join-Path ([IO.Path]::GetTempPath()) ("eef-llamacpp-modules-" + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $work | Out-Null
$entries = @()
try {
    foreach ($source in $sources) {
        $download = Join-Path $work $source.file
        Invoke-WebRequest -Uri "$base/$($source.file)" -OutFile $download -UseBasicParsing
        $actual = (Get-FileHash -LiteralPath $download -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($actual -ne $source.sha256) { throw "$($source.file) checksum mismatch" }
        & $scanScript -Path $download -ReportPath (Join-Path $output "$($source.file).scan.json")
        $staging = Join-Path $work $source.id
        Expand-Archive -LiteralPath $download -DestinationPath $staging
        Remove-Item -LiteralPath $download
        if ($source.id -ne 'eef.cuda-runtime' -and -not (Test-Path -LiteralPath (Join-Path $staging 'llama-server.exe'))) {
            throw "$($source.file) holds no llama-server.exe at its root"
        }
        Copy-Item -LiteralPath $license -Destination (Join-Path $staging 'LICENSE-llama.cpp')
        $manifest = [ordered]@{
            schema_version = 1
            id = $source.id
            version = $moduleVersion
            kind = 'runtime'
            description = $source.description
            min_engine = $MinEngine
            requires = @($source.requires)
        }
        [IO.File]::WriteAllText((Join-Path $staging 'module.json'), ($manifest | ConvertTo-Json -Depth 4), [Text.UTF8Encoding]::new($false))
        $archiveName = "$($source.id)-$moduleVersion-module.zip"
        $archive = Join-Path $output $archiveName
        if (Test-Path -LiteralPath $archive) { Remove-Item -LiteralPath $archive }
        Compress-Archive -Path (Join-Path $staging '*') -DestinationPath $archive -CompressionLevel Optimal
        Remove-Item -LiteralPath $staging -Recurse -Force
        $item = Get-Item -LiteralPath $archive
        if ($item.Length -gt 512MB) { throw "$archiveName is larger than the 512 MiB module limit" }
        & $scanScript -Path $archive -ReportPath (Join-Path $output "$archiveName.scan.json")
        $entries += [ordered]@{
            id = $source.id
            version = $moduleVersion
            kind = 'runtime'
            description = $source.description
            min_engine = $MinEngine
            requires = @($source.requires)
            archive = $archiveName
            sha256 = (Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash.ToLowerInvariant()
            size_bytes = $item.Length
        }
        Write-Host "$archiveName $($item.Length) bytes"
    }
    [IO.File]::WriteAllText((Join-Path $output 'module-index-entries.json'), (ConvertTo-Json -InputObject @($entries) -Depth 4), [Text.UTF8Encoding]::new($false))
} finally {
    Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
}
