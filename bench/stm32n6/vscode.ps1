#Requires -Version 5.1
<#
.SYNOPSIS
Bench-tests a VS Code Cortex-Debug session against `dseg gdb` on an STM32N6570-DK.

.DESCRIPTION
Starts a private dseg daemon and `dseg gdb` on the board through its STLINK-V3EC, then runs
VS Code with the test in vscode/ (as an extension test, in a window of its own with a
fresh profile). The test starts the Cortex-Debug configuration a person would write,
with "servertype": "external" and "gdbTarget" pointing at `dseg gdb`, and checks:

  1. The launch (Cortex-Debug's `monitor reset halt`, `load`, `monitor reset halt`, run to
     main) stops at main. On the N6 the resets start the program again from its vector
     table instead of resetting the chip, which would close debug access.
  2. Watches, the variables view and memory reads.
  3. A line breakpoint in the firmware's loop.
  4. Pause and continue.
  5. Step over.
  6. Cortex-Debug's reset button.
  7. Stopping the session.
  8. The firmware runs after the session, without anything resuming it.

Afterwards the board is left running the bench firmware. Only SRAM is written. Needs VS
Code with the Cortex-Debug extension (marus25.cortex-debug) installed, and
arm-none-eabi-gdb.

.PARAMETER Gdb
arm-none-eabi-gdb for Cortex-Debug. Left out, the first one on PATH. Give the full path
when an old GDB comes first on PATH; GDB 10 or later is known to work.

.PARAMETER Code
VS Code's executable (Code.exe on Windows, not code.cmd). Left out, the per-user install.

.PARAMETER Probe
The ST-LINK to use: its probe id from `dseg call probe.list` or its serial number. Left
out, the only ST-LINK plugged in.

.PARAMETER Port
TCP port for `dseg gdb`.

.PARAMETER GdbTarget
The address Cortex-Debug connects to. Left out, localhost:<Port>, as people write it.

.PARAMETER SpeedKhz
SWD clock in kHz.

.PARAMETER SkipBuild
Use the dseg and firmware builds already in place.

.EXAMPLE
.\bench\stm32n6\vscode.ps1 -SkipBuild -Gdb 'C:\Program Files (x86)\Arm GNU Toolchain arm-none-eabi\13.2 Rel1\bin\arm-none-eabi-gdb.exe'
#>
[CmdletBinding()]
param(
    [string]$Gdb,
    [string]$Code,
    [string]$Probe,
    [int]$Port = 3333,
    [string]$GdbTarget,
    [int]$SpeedKhz = 8000,
    [switch]$SkipBuild
)

$ErrorActionPreference = 'Stop'
$OutputEncoding = New-Object System.Text.UTF8Encoding $false
try { [Console]::InputEncoding = $OutputEncoding } catch { }

$here = $PSScriptRoot
$repo = [IO.Path]::GetFullPath([IO.Path]::Combine($here, '..', '..'))
$onWindows = [Environment]::OSVersion.Platform -eq [PlatformID]::Win32NT
$exe = if ($onWindows) { '.exe' } else { '' }
$dseg = [IO.Path]::Combine($repo, 'target', 'release', "dseg$exe")
$firmwareDir = [IO.Path]::Combine($here, 'firmware')
$elf = [IO.Path]::Combine($firmwareDir, 'target', 'thumbv8m.main-none-eabihf', 'release', 'n6-rtt-bench')
$source = [IO.Path]::Combine($firmwareDir, 'src', 'main.rs')
$testDir = [IO.Path]::Combine($here, 'vscode')
$stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
$logDir = [IO.Path]::Combine($here, 'logs')
New-Item -ItemType Directory -Force -Path $logDir | Out-Null
$log = [IO.Path]::Combine($logDir, "vscode-$stamp.log")
$journal = [IO.Path]::Combine($logDir, "vscode-journal-$stamp.jsonl")
$resultsFile = [IO.Path]::Combine($logDir, "vscode-$stamp.json")
$profileDir = [IO.Path]::Combine($logDir, "vscode-profile-$stamp")
if (-not $GdbTarget) { $GdbTarget = "localhost:$Port" }

function Write-Log([string]$Text) {
    Add-Content -Path $log -Value $Text -Encoding UTF8
}

# Calls one API method through the daemon, as an agent, and returns the answer. An answer
# with an error throws, with the server's message and hint.
function Invoke-Dseg([string]$Method, [hashtable]$Params = @{}) {
    $body = ConvertTo-Json -InputObject $Params -Compress -Depth 10
    Write-Log ">> dseg call $Method $body"
    $lines = $body | & $dseg call $Method - --json --as agent
    $code = $LASTEXITCODE
    $text = ($lines | Out-String).Trim()
    if (-not $text) { throw "dseg call $Method printed nothing (exit $code); its error is above" }
    Write-Log "<< (exit $code) $text"
    $answer = $text | ConvertFrom-Json
    if ($answer.PSObject.Properties.Name -contains 'error') {
        throw "$Method failed: $($answer.error.message)"
    }
    $answer
}

if (-not $Gdb) {
    $found = Get-Command 'arm-none-eabi-gdb' -ErrorAction SilentlyContinue
    if (-not $found) { throw 'no arm-none-eabi-gdb on PATH: give one with -Gdb' }
    $Gdb = $found.Source
}
if (-not $Code) {
    $Code = if ($onWindows) {
        [IO.Path]::Combine($env:LOCALAPPDATA, 'Programs', 'Microsoft VS Code', 'Code.exe')
    } else {
        '/usr/share/code/code'
    }
}
foreach ($file in @($Gdb, $Code)) {
    if (-not (Test-Path $file)) { throw "$file is missing: give it with -Gdb or -Code" }
}
Write-Log "STM32N6 Cortex-Debug bench, $(Get-Date -Format o)"
Write-Log "gdb $Gdb; VS Code $Code; target $GdbTarget"
Write-Host "Log: $log"

if (-not $SkipBuild) {
    Push-Location $repo
    try {
        & cargo build --release -p dseg-cli
        if ($LASTEXITCODE -ne 0) { throw 'building dseg failed' }
    } finally { Pop-Location }
    Push-Location $firmwareDir
    try {
        & cargo build --release
        if ($LASTEXITCODE -ne 0) { throw 'building the bench firmware failed' }
    } finally { Pop-Location }
}
foreach ($file in @($dseg, $elf)) {
    if (-not (Test-Path $file)) { throw "$file is missing: run without -SkipBuild" }
}

# A daemon of our own, so an older one left running cannot answer.
$endpoint = if ($onWindows) { "dseg-vscode-n6-$PID" } else { [IO.Path]::Combine([IO.Path]::GetTempPath(), "dseg-vscode-n6-$PID.sock") }
$env:DSEG_ENDPOINT = $endpoint
$daemon = Start-Process -FilePath $dseg -ArgumentList @('daemon', '--endpoint', $endpoint, '--journal', $journal) -PassThru `
    -RedirectStandardOutput ([IO.Path]::Combine($logDir, "vscode-daemon-$stamp.out")) `
    -RedirectStandardError ([IO.Path]::Combine($logDir, "vscode-daemon-$stamp.err"))
Start-Sleep -Milliseconds 1500

$server = $null
$session = $null
$results = @()
$serverErr = [IO.Path]::Combine($logDir, "vscode-server-$stamp.err")
try {
    $answer = Invoke-Dseg 'probe.list'
    $candidates = @($answer.probes | Where-Object { $_.kind -eq 'st-link' })
    if ($Probe) {
        $candidates = @($candidates | Where-Object { $_.probe -eq $Probe -or $_.serial -eq $Probe -or $_.probe -eq "probe:$Probe" })
    }
    if ($candidates.Count -ne 1) { throw "need exactly one ST-LINK, found $($candidates.Count); pick one with -Probe" }
    $probeId = $candidates[0].probe

    $serverArgs = @('gdb', '--endpoint', $endpoint, '--probe', $probeId, '--image', $elf, '--port', "$Port", '--speed-khz', "$SpeedKhz", '--as', 'app')
    $server = Start-Process -FilePath $dseg -ArgumentList $serverArgs -PassThru `
        -RedirectStandardOutput ([IO.Path]::Combine($logDir, "vscode-server-$stamp.out")) -RedirectStandardError $serverErr
    $deadline = (Get-Date).AddSeconds(20)
    while (-not ((Test-Path $serverErr) -and ((Get-Content $serverErr -Raw) -match 'serving'))) {
        if ($server.HasExited) { throw "dseg gdb exited: $(Get-Content $serverErr -Raw)" }
        if ((Get-Date) -gt $deadline) { throw "dseg gdb is not serving after 20 s" }
        Start-Sleep -Milliseconds 200
    }
    $session = (Invoke-Dseg 'session.status').state.session
    # Needed at the end, to close the session and let go of the ST-LINK cleanly.
    if (-not $session) { throw 'session.status named no session' }

    # VS Code in a window of its own, with a fresh profile, running the test in vscode/.
    $env:DSEG_BENCH_GDB = $Gdb
    $env:DSEG_BENCH_ELF = $elf
    $env:DSEG_BENCH_SOURCE = $source
    $env:DSEG_BENCH_TARGET = $GdbTarget
    $env:DSEG_BENCH_RESULTS = $resultsFile
    $env:DSEG_BENCH_LOG = $log
    Remove-Item Env:\ELECTRON_RUN_AS_NODE -ErrorAction SilentlyContinue
    $codeArgs = @(
        "--extensionDevelopmentPath=`"$testDir`"",
        "--extensionTestsPath=`"$([IO.Path]::Combine($testDir, 'run.js'))`"",
        "--user-data-dir=`"$profileDir`"",
        '--disable-workspace-trust', '--skip-welcome', '--skip-release-notes', '--new-window',
        "`"$firmwareDir`""
    )
    Write-Host "Running Cortex-Debug in VS Code against $GdbTarget ..."
    $vscode = Start-Process -FilePath $Code -ArgumentList $codeArgs -PassThru
    $finished = $vscode.WaitForExit(300000)
    if (-not $finished) {
        # Only this test's VS Code: its own profile makes it an instance of its own, apart
        # from any other VS Code window, and the tree takes its GDB with it.
        & taskkill.exe /PID $vscode.Id /T /F 2>&1 | Out-Null
        Start-Sleep -Milliseconds 1000
    }
    if (Test-Path $resultsFile) {
        # Windows PowerShell 5.1 passes a JSON array down the pipeline as one object, so
        # each row is sent on by itself.
        $results = @(Get-Content $resultsFile -Raw | ConvertFrom-Json | ForEach-Object { $_ })
    } elseif ($finished) {
        throw "the test wrote no results; see $log"
    }
    if (-not $finished) {
        $results += [pscustomobject]@{ Check = 'VS Code finishes the test'; Result = 'FAIL'; Ms = 300000; Detail = "it did not finish within 5 minutes and was stopped; the rows above are the checks it finished, and $log has the debug adapter's messages" }
    }

    # What the session left behind, seen from the debug server.
    $timer = [Diagnostics.Stopwatch]::StartNew()
    try {
        # Cortex-Debug's Stop drops GDB's connection without detaching; dseg gdb then lets
        # the core run, as a detach does. A core left halted is resumed, so that the board
        # is left running, but the check fails.
        $state = (Invoke-Dseg 'session.status').state.run
        if ($state -eq 'halted') {
            Invoke-Dseg 'core.resume' | Out-Null
            throw 'stopping the session left the core halted'
        }
        $first = (Invoke-Dseg 'var.inspect' @{ expression = 'BENCH_COUNTER' }).value
        Start-Sleep -Milliseconds 300
        $second = (Invoke-Dseg 'var.inspect' @{ expression = 'BENCH_COUNTER' }).value
        if ($second -eq $first) { throw "BENCH_COUNTER stayed at $first" }
        $results += [pscustomobject]@{ Check = 'The firmware runs after the session'; Result = 'PASS'; Ms = $timer.ElapsedMilliseconds; Detail = "the core is $state; BENCH_COUNTER $first then $second" }
    } catch {
        $results += [pscustomobject]@{ Check = 'The firmware runs after the session'; Result = 'FAIL'; Ms = $timer.ElapsedMilliseconds; Detail = $_.Exception.Message }
    }
} catch {
    Write-Host "Stopped early: $($_.Exception.Message)" -ForegroundColor Red
    Write-Log "stopped early: $($_.Exception.Message)"
    $results += [pscustomobject]@{ Check = 'The run'; Result = 'FAIL'; Ms = 0; Detail = $_.Exception.Message }
} finally {
    if ($server -and -not $server.HasExited) { Stop-Process -Id $server.Id -ErrorAction SilentlyContinue }
    if ($session) {
        try { Invoke-Dseg 'session.close' @{ session = $session } | Out-Null } catch { Write-Log "closing the session: $($_.Exception.Message)" }
    }
    Stop-Process -Id $daemon.Id -ErrorAction SilentlyContinue
    Start-Sleep -Milliseconds 500
    if (Test-Path $serverErr) { Write-Log "dseg gdb said:`n$((Get-Content $serverErr -Raw))" }
}

$results | ConvertTo-Json -Depth 4 | Set-Content -Path $resultsFile -Encoding UTF8
Write-Host ""
$results | Format-Table -AutoSize -Wrap Check, Result, Ms, Detail | Out-String -Width 200 | Write-Host
$failed = @($results | Where-Object { $_.Result -eq 'FAIL' }).Count
$passed = @($results | Where-Object { $_.Result -eq 'PASS' }).Count
Write-Host "$passed passed, $failed failed. Log: $log"
if ($failed -gt 0) { exit 1 }
exit 0
