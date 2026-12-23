<#
.SYNOPSIS
Checks two paired PCs with each other: pairing, chat, files and a split job.

.DESCRIPTION
Run the same command on both PCs, in any order, while eef and eefn run:

  powershell -ExecutionPolicy Bypass -File tools\two-pc-check.ps1

The PC with the coordinator leads and prints the result. The other one answers
it through chat. Needs only Windows PowerShell. See docs/TWO_PC_TEST.md.

.PARAMETER Partner
The other PC's name, needed only when more than one is ready.

.PARAMETER WaitMinutes
How long to wait for the other PC to be ready and to start its half.
#>
param(
    [string]$Partner = '',
    [int]$NodePort = 51336,
    [int]$CoordinatorPort = 51334,
    [ValidateRange(1, 60)][int]$WaitMinutes = 10
)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
# Only ever this PC, so never through a proxy.
[System.Net.WebRequest]::DefaultWebProxy = $null
$node = "http://127.0.0.1:$NodePort"
$coordinator = "http://127.0.0.1:$CoordinatorPort"
$onWindows = $env:OS -eq 'Windows_NT'
$prefix = 'eef two-PC check'
$sentMessages = @()
$savedFiles = @()
$script:run = ''
$script:conversation = ''
$script:other = $null
$script:results = @()

# Results may be shared, so they never hold an address.
function Hide([string]$text) {
    $text = $text -replace '\b\d{1,3}(\.\d{1,3}){3}(:\d+)?\b', '(address)'
    $text -replace '(?i)\[?(?<![\w:])[0-9a-f]{0,4}(:[0-9a-f]{0,4}){3,7}\]?(:\d+)?', '(address)'
}
function Reason($failure) {
    $text = $failure.Exception.Message
    if ($failure.ErrorDetails -and $failure.ErrorDetails.Message) {
        $text = $failure.ErrorDetails.Message
        try { $text = ($text | ConvertFrom-Json).error } catch { }
    }
    Hide "$text"
}
function Get-Api([string]$url) {
    Invoke-RestMethod -Uri $url -TimeoutSec 10 -UseBasicParsing
}
function Send-Api([string]$url, $body) {
    Invoke-RestMethod -Uri $url -Method Post -ContentType 'application/json' -TimeoutSec 30 -UseBasicParsing `
        -Body (ConvertTo-Json $body -Depth 12 -Compress)
}
function Chat([hashtable]$command) { Send-Api "$node/api/commands/chat" $command }
# Waits until the block returns something, for at most so many seconds.
function Wait-For([string]$what, [int]$seconds, [scriptblock]$block) {
    $clock = [System.Diagnostics.Stopwatch]::StartNew()
    $last = ''
    while ($clock.Elapsed.TotalSeconds -lt $seconds) {
        try {
            $value = & $block
            if ($value) { return $value }
        } catch { $last = ': ' + (Reason $_) }
        Start-Sleep -Milliseconds 400
    }
    throw "no $what within $seconds seconds$last"
}

function Send-Text([string]$text, [hashtable]$more = @{}) {
    $command = @{operation = 'send'; conversation = $script:conversation; text = "$prefix $($script:run) $text"
        client_id = [guid]::NewGuid().ToString()}
    foreach ($key in $more.Keys) { $command[$key] = $more[$key] }
    $id = (Chat $command).message.id
    $script:sentMessages += $id
    $id
}
function Messages { (Chat @{operation = 'messages'; conversation = $script:conversation}).messages }
# The other PC's messages of this run that start with this word.
function Received([string]$word) {
    @(Messages | Where-Object {
            $_.from_node -eq $script:other.node_id -and -not $_.deleted -and
            $_.text -like "$prefix $($script:run) $word*"
        })
}
function Hash([string]$path) { (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash.ToLowerInvariant() }

# Two different files of one name, so that the second needs another name.
function Send-Files {
    foreach ($number in 1, 2) {
        $path = Join-Path ([System.IO.Path]::GetTempPath()) "eef-check-$($script:run)-$number.tmp"
        try {
            $bytes = New-Object byte[] 262144
            (New-Object System.Random).NextBytes($bytes)
            [System.IO.File]::WriteAllBytes($path, $bytes)
            $upload = Invoke-RestMethod -Uri "$node/api/commands/chat/file" -Method Post -InFile $path `
                -ContentType 'application/octet-stream' -TimeoutSec 60 -UseBasicParsing
            [void](Send-Text "file $(Hash $path)" @{file = $upload.file; file_name = "eef-check-$($script:run).txt"})
        } finally { Remove-Item -LiteralPath $path -ErrorAction SilentlyContinue }
    }
}
# Saves them and says "<same bytes> <marked> <second renamed>".
function Receive-Files {
    $offers = Wait-For 'two files' 60 { $found = Received 'file '; if ($found.Count -ge 2) { , $found } }
    $same = $true; $marked = $true; $names = @()
    foreach ($offer in $offers[0..1]) {
        if ($offer.file.bytes -ne 262144) { throw 'the other PC offered another file than agreed' }
        [void](Chat @{operation = 'file_save'; message = $offer.id})
        $file = Wait-For 'saved file' 60 {
            $now = (Messages | Where-Object { $_.id -eq $offer.id }).file
            if ($now.state -eq 'failed') { throw "$($now.error)" }
            if ($now.state -eq 'saved') { $now }
        }
        $hash = ($offer.text -split ' ')[-1]
        if ((Hash $file.path) -eq $hash) { $script:savedFiles += @{path = $file.path; hash = $hash} } else { $same = $false }
        if ($onWindows) {
            $zone = Get-Content -LiteralPath $file.path -Stream Zone.Identifier -ErrorAction SilentlyContinue
            if (-not ("$zone" -match 'ZoneId=3')) { $marked = $false }
        }
        $names += [System.IO.Path]::GetFileName($file.path)
    }
    $renamed = $names[0] -eq "eef-check-$($script:run).txt" -and $names[1] -eq "eef-check-$($script:run) (2).txt"
    "$same $(if ($onWindows) { $marked } else { 'untested' }) $renamed"
}

function Remove-Traces {
    foreach ($file in $script:savedFiles) {
        if ((Test-Path -LiteralPath $file.path) -and (Hash $file.path) -eq $file.hash) { Remove-Item -LiteralPath $file.path }
    }
    foreach ($id in $script:sentMessages) { try { [void](Chat @{operation = 'delete'; message = $id}) } catch { } }
}
function Result([string]$name, [string]$result, [string]$detail = '') {
    $script:results += $result
    if ($detail) { $name += ' (' + (Hide $detail) + ')' }
    Write-Host ('  {0,-6} {1}' -f $result, $name)
}
function Check([string]$name, [scriptblock]$block) {
    try { Result $name 'pass' "$(& $block)" } catch { Result $name 'FAIL' (Reason $_) }
}
# One line for each of the three things that a "got" answer says.
function Report-Files([string]$direction, [scriptblock]$block) {
    $names = "Two files $direction", "Warning mark on files $direction", "Second file $direction gets the name (2)"
    try { $answer = "$(& $block)" -split ' ' } catch {
        Result $names[0] 'FAIL' (Reason $_)
        foreach ($name in $names[1, 2]) { Result $name 'skip' 'no file arrived' }
        return
    }
    for ($i = 0; $i -lt 3; $i++) {
        Result $names[$i] $(switch ($answer[$i]) { 'True' { 'pass' } 'untested' { 'skip' } default { 'FAIL' } })
    }
}

function Find-Partner {
    $state = Chat @{operation = 'state'}
    if (-not $state.enabled) { throw 'chat is off on this PC: turn on the module eef.chat' }
    $ready = @($state.people | Where-Object { $_.online -and $_.chat -eq 'ready' -and (-not $Partner -or $_.name -eq $Partner) })
    if ($ready.Count -gt 1) { throw "more than one PC is ready; add -Partner with one of: $(($ready | ForEach-Object { $_.name }) -join ', ')" }
    $ready
}

function Lead($devices) {
    $me = $devices | Where-Object { $_.node_id -eq $script:me }
    $them = $devices | Where-Object { $_.node_id -eq $script:other.node_id }
    Check 'Both PCs are connected' {
        if (-not $me.connected -or -not $them.connected) { throw 'one of them is not connected' }
    }
    Check 'Both PCs run the same version' {
        # An eef node older than 0.5.0-alpha.13 does not say its version.
        $here = $me.telemetry.version
        $there = $them.telemetry.version
        if (-not $here -or -not $there) { throw 'one of them does not say its version; compare eefn --version on both' }
        if ($here -ne $there) { throw "$here here, $there there" }
        $here
    }
    Check 'Each PC has a credential of its own' {
        $known = (Get-Api "$coordinator/api/commands/credentials").applied_policy.identities
        foreach ($pc in $me, $them) {
            $record = $known | Where-Object { $_.node_id -eq $pc.node_id }
            if (-not $record -or $record.state -ne 'provisioned') { throw "$($pc.name) has none; pair it with an invite" }
        }
    }
    $script:run = [guid]::NewGuid().ToString('N').Substring(0, 8)
    Write-Host "  Now start the same command on $($script:other.name), if it does not run yet."
    $answered = $false
    try {
        $start = Send-Text 'start'
        Check 'A message to the other PC' {
            Wait-For 'delivery' 60 { (Messages | Where-Object { $_.id -eq $start }).state -eq 'delivered' } | Out-Null
        }
        Check 'A message back' {
            Wait-For 'answer from the script on the other PC' ($WaitMinutes * 60) { Received 'hello' } | Out-Null
        }
        $answered = $script:results[-1] -eq 'pass'
    } catch { Result 'A message to the other PC' 'FAIL' (Reason $_) }
    if ($answered) {
        Report-Files 'to the other PC' {
            Send-Files
            $got = Wait-For 'news of the files from the other PC' 150 { Received 'got ' }
            $text = $got[0].text.Substring("$prefix $($script:run) got ".Length)
            if ($text -like 'error*') { throw $text }
            $text
        }
        Report-Files 'from the other PC' { Receive-Files }
    }
    Check 'One job split across both PCs' { Split-Job }
    if ($answered) {
        try {
            [void](Send-Text 'done')
            Wait-For 'goodbye' 60 { Received 'bye' } | Out-Null
        } catch { Write-Host "  The other PC did not say that it is done: $(Reason $_)" }
    }
}
# Both PCs report about themselves at once, then this one again.
function Split-Job {
    $graph = "two-pc-check-$($script:run)"
    $part = { param($id, $on, $after) @{part_id = $id; node_id = $on; capability = 'system.info'; action = 'run'
            depends_on = @($after); max_execution_ms = 10000; yield_to_user = $false} }
    $parts = @((& $part 'here' $script:me @()), (& $part 'there' $script:other.node_id @()),
        (& $part 'after-both' $script:me @('here', 'there')))
    $runtime = (Get-Api "$coordinator/api/commands/graphs").runtime_id
    $ask = { param($command) Send-Api "$coordinator/api/commands/graphs" @{schema_version = 1; expected_runtime_id = $runtime; command = $command} }
    [void](& $ask @{operation = 'propose'; graph = $graph; spec = @{parts = $parts}})
    try { [void](& $ask @{operation = 'approve'; graph = $graph}) } catch {
        $why = $_
        try { [void](& $ask @{operation = 'withdraw'; graph = $graph}) } catch { }
        throw $why
    }
    $ended = Wait-For 'end of the job' 90 {
        $now = (& $ask @{operation = 'show'; graph = $graph}).graphs[0]
        if ($now.status -notin 'proposed', 'running') { $now }
    }
    if ($ended.status -ne 'succeeded') {
        throw "it $($ended.status): " + (($ended.parts | ForEach-Object { "$($_.part_id) $($_.status) $($_.refusal)".Trim() }) -join ', ')
    }
}

function Answer {
    Write-Host "  This PC answers $($script:other.name). The result appears there."
    $recent = [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds() - 60000 * $WaitMinutes
    $start = Wait-For 'start from the PC with the coordinator' ($WaitMinutes * 60) {
        Messages | Where-Object { $_.from_node -eq $script:other.node_id -and -not $_.deleted -and
            $_.at_ms -gt $recent -and $_.text -match "^$prefix [0-9a-f]{8} start$" } | Select-Object -Last 1
    }
    $script:run = ($start.text -split ' ')[-2]
    [void](Send-Text 'hello')
    try { $got = Receive-Files } catch { $got = "error: $(Reason $_)" }
    [void](Send-Text "got $got")
    Send-Files
    Wait-For 'end of the check' 300 { Received 'done' } | Out-Null
    $bye = Send-Text 'bye'
    # The other PC reads it before it goes.
    try { Wait-For 'delivery' 30 { (Messages | Where-Object { $_.id -eq $bye }).state -eq 'delivered' } | Out-Null } catch { }
    Start-Sleep -Seconds 5
}

try {
    try { $script:me = (Get-Api "$node/api/status").node_id } catch { throw "eefn does not answer on this PC: $(Reason $_)" }
    $script:other = Wait-For 'other PC with chat on' ($WaitMinutes * 60) { Find-Partner }
    $script:conversation = "pc:$($script:other.node_id)"
    # A backup coordinator runs too, but no PC is connected to it.
    $devices = @()
    try { $devices = @((Get-Api "$coordinator/api/status").world.devices) } catch { }
    $leads = @($devices | Where-Object { $_.connected -and $_.node_id -eq $script:me }).Count -gt 0
    Write-Host "Two-PC check with $($script:other.name)"
    if ($leads) { Lead $devices } else { Answer }
} catch {
    Result 'The check itself' 'FAIL' (Reason $_)
} finally { Remove-Traces }

$failed = @($script:results | Where-Object { $_ -eq 'FAIL' }).Count
Write-Host $(if ($failed) { "Two-PC check: $failed failed" } else { 'Two-PC check: done, nothing failed' })
exit [int]($failed -gt 0)
