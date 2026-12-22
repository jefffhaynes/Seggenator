#Requires -Version 5.1
<#
.SYNOPSIS
Bench-tests dseg on an STM32N6570-DK through the board's own STLINK-V3EC, or through
another probe named with -Probe, such as probe-hs.

.DESCRIPTION
Builds dseg and the bench firmware (firmware/), starts a private dseg daemon, and runs
these checks against the board, printing a table of results at the end:

  1. The ST-LINK is listed.
  2. A session opens and identifies an STM32N6 with a Cortex-M55.
  3. SRAM writes read back, and 64 KiB each way is timed.
  4. The core halts, its registers read, it steps one instruction and resumes.
  5. The bench firmware loads into SRAM and starts (flash.program into RAM).
  6. The firmware runs: BENCH_MAGIC reads by symbol and BENCH_COUNTER rises.
  7. RTT lines arrive, and a line sent on the down channel comes back echoed.
  8. A breakpoint in the running loop halts the core there.
  9. The session closes, and the `dseg rtt` viewer and `dseg rtt send` work on their own.

Nothing goes to flash or fuses, and the chip is never reset: on the STM32N6 a reset closes
debug access until the board is power-cycled.

Before running:
  - Set BOOT1 to 1 (development boot) and BOOT0 to 0, then power-cycle the board.
  - Plug the USB cable into the board's ST-LINK USB-C port.
  - Install ST's ST-LINK USB driver (STM32CubeProgrammer installs it). The ST-LINK
    firmware must be V3J2 or later; STM32CubeProgrammer can update it.
  - Close STM32CubeIDE and STM32CubeProgrammer so that the ST-LINK is free.

Everything the script runs and every answer goes to logs/bench-<time>.log next to this
script, and a JSON copy of the results table to logs/bench-<time>.json.

.PARAMETER Probe
The probe to use: its probe id from `dseg call probe.list` or its serial number. A probe
named here is used whatever its kind, so probe-hs (listed as a CMSIS-DAP probe) works
too. Left out, the only ST-LINK plugged in.

.PARAMETER SpeedKhz
SWD clock in kHz. The probe picks the fastest clock it offers at or below this.

.PARAMETER SkipBuild
Use the dseg and firmware builds already in place.

.PARAMETER Simulate
Run against a simulated STM32N6 instead of the board, to try the script without
hardware. The simulator runs no firmware, so the checks from step 6 on fail.

.EXAMPLE
.\bench\stm32n6\bench.ps1

.EXAMPLE
.\bench\stm32n6\bench.ps1 -SpeedKhz 3300 -SkipBuild
#>
[CmdletBinding()]
param(
    [string]$Probe,
    [int]$SpeedKhz = 8000,
    [switch]$SkipBuild,
    [switch]$Simulate
)

$ErrorActionPreference = 'Stop'

# Pipe JSON to dseg as UTF-8 without a byte order mark. Windows PowerShell adds one when
# the console's code page is UTF-8 (dseg also skips it).
$OutputEncoding = New-Object System.Text.UTF8Encoding $false
try { [Console]::InputEncoding = $OutputEncoding } catch { }

$here = $PSScriptRoot
$repo = [IO.Path]::GetFullPath([IO.Path]::Combine($here, '..', '..'))
$onWindows = [Environment]::OSVersion.Platform -eq [PlatformID]::Win32NT
$exe = if ($onWindows) { '.exe' } else { '' }
$dseg = [IO.Path]::Combine($repo, 'target', 'release', "dseg$exe")
$firmwareDir = [IO.Path]::Combine($here, 'firmware')
$elf = [IO.Path]::Combine($firmwareDir, 'target', 'thumbv8m.main-none-eabihf', 'release', 'n6-rtt-bench')
$stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
$logDir = [IO.Path]::Combine($here, 'logs')
New-Item -ItemType Directory -Force -Path $logDir | Out-Null
$log = [IO.Path]::Combine($logDir, "bench-$stamp.log")
$journal = [IO.Path]::Combine($logDir, "journal-$stamp.jsonl")
$resultsFile = [IO.Path]::Combine($logDir, "bench-$stamp.json")

# SRAM the checks use: AXISRAM2 above the firmware image (0x34180400, a few KiB) and
# below its stack (top 0x341FFD00).
$scratch = 0x341A0000
$results = New-Object System.Collections.Generic.List[object]

function Write-Log([string]$Text) {
    Add-Content -Path $log -Value $Text -Encoding UTF8
}

function Write-Step([string]$Text) {
    Write-Host ""
    Write-Host "== $Text" -ForegroundColor Cyan
    Write-Log "`n== $Text"
}

function Assert([bool]$Condition, [string]$Message) {
    if (-not $Condition) { throw $Message }
}

function Hex([long]$Value) {
    '0x{0:x8}' -f $Value
}

# Calls one API method through the daemon and returns the answer. An answer with an error
# throws, with the server's message and hint.
function Invoke-Dseg([string]$Method, [hashtable]$Params = @{}) {
    $body = ConvertTo-Json -InputObject $Params -Compress -Depth 10
    $shown = if ($body.Length -gt 300) { $body.Substring(0, 300) + '...' } else { $body }
    Write-Log ">> $Method $shown"
    $lines = $body | & $dseg call $Method - --json --as agent
    $code = $LASTEXITCODE
    $text = ($lines | Out-String).Trim()
    if (-not $text) { throw "dseg call $Method printed nothing (exit $code); its error is above" }
    $logged = if ($text.Length -gt 4000) { $text.Substring(0, 4000) + "`n..." } else { $text }
    Write-Log "<< (exit $code) $logged"
    try {
        $answer = $text | ConvertFrom-Json
    } catch {
        throw "dseg call $Method printed no JSON (exit $code): $text"
    }
    if ($answer.PSObject.Properties.Name -contains 'error') {
        $e = $answer.error
        $hint = if ($e.PSObject.Properties.Name -contains 'hint') { " ($($e.hint))" } else { '' }
        throw "$Method failed: $($e.message)$hint"
    }
    $answer
}

# Runs one check and records PASS with the detail the check returns, or FAIL with the
# error it throws. Returns whether it passed.
function Test-Step([string]$Name, [scriptblock]$Body) {
    Write-Step $Name
    $timer = [Diagnostics.Stopwatch]::StartNew()
    try {
        $detail = (& $Body | Out-String).Trim()
        $results.Add([pscustomobject]@{ Check = $Name; Result = 'PASS'; Ms = $timer.ElapsedMilliseconds; Detail = $detail })
        Write-Host "   PASS  $detail" -ForegroundColor Green
        Write-Log "PASS $detail"
        $true
    } catch {
        $message = $_.Exception.Message
        $results.Add([pscustomobject]@{ Check = $Name; Result = 'FAIL'; Ms = $timer.ElapsedMilliseconds; Detail = $message })
        Write-Host "   FAIL  $message" -ForegroundColor Red
        Write-Log "FAIL $message"
        $false
    }
}

function Skip-Step([string]$Name, [string]$Why) {
    $results.Add([pscustomobject]@{ Check = $Name; Result = 'SKIP'; Ms = 0; Detail = $Why })
    Write-Host "== $Name" -ForegroundColor Cyan
    Write-Host "   SKIP  $Why" -ForegroundColor Yellow
    Write-Log "SKIP $Name : $Why"
}

# Reads RTT lines until one matches $Pattern or $TimeoutMs passes. Returns the matching
# line's text, or throws with the last lines seen.
function Wait-RttLine([string]$Pattern, [int]$TimeoutMs, [ref]$Cursor) {
    $deadline = (Get-Date).AddMilliseconds($TimeoutMs)
    $seen = New-Object System.Collections.Generic.List[string]
    while ((Get-Date) -lt $deadline) {
        $params = @{ wait_ms = 1000; max_lines = 200 }
        if ($null -ne $Cursor.Value) { $params.cursor = $Cursor.Value }
        $answer = Invoke-Dseg 'rtt.read' $params
        if ($answer.PSObject.Properties.Name -contains 'next_cursor') { $Cursor.Value = $answer.next_cursor }
        foreach ($line in @($answer.lines)) {
            if ($null -eq $line) { continue }
            $seen.Add([string]$line.text)
            if ([string]$line.text -match $Pattern) { return [string]$line.text }
        }
    }
    $tail = ($seen | Select-Object -Last 5) -join ' | '
    throw "no RTT line matched /$Pattern/ within $($TimeoutMs / 1000) s; last lines: $tail"
}

function Get-Register([string]$Name) {
    $answer = Invoke-Dseg 'core.registers' @{ names = @($Name) }
    [Convert]::ToInt64(([string]$answer.registers[0].value).Substring(2), 16)
}

function Wait-Run([string]$Want, [int]$TimeoutMs) {
    $deadline = (Get-Date).AddMilliseconds($TimeoutMs)
    do {
        $status = Invoke-Dseg 'session.status'
        if ($status.state.run -eq $Want) { return $status }
        Start-Sleep -Milliseconds 100
    } while ((Get-Date) -lt $deadline)
    throw "the core is $($status.state.run), not $Want, after $($TimeoutMs / 1000) s"
}

Write-Log "STM32N6 bench, $(Get-Date -Format o)"
Write-Log "repo $repo"
Write-Host "Log: $log"

# Build.
if (-not $SkipBuild) {
    Write-Step 'Building dseg (release)'
    Push-Location $repo
    try {
        & cargo build --release -p dseg-cli
        if ($LASTEXITCODE -ne 0) { throw 'building dseg failed' }
    } finally { Pop-Location }
    Write-Step 'Building the bench firmware'
    Push-Location $firmwareDir
    try {
        & cargo build --release
        if ($LASTEXITCODE -ne 0) { throw 'building the bench firmware failed' }
    } finally { Pop-Location }
}
foreach ($file in @($dseg, $elf)) {
    if (-not (Test-Path $file)) { throw "$file is missing: run without -SkipBuild" }
}
$commit = & {
    # Windows PowerShell turns a native command's redirected stderr into errors.
    $ErrorActionPreference = 'Continue'
    & git -C $repo rev-parse --short HEAD 2>$null
}
Write-Log "commit $commit"

# A daemon of our own, so an older one left running cannot answer.
$endpoint = if ($onWindows) { "dseg-bench-n6-$PID" } else { [IO.Path]::Combine([IO.Path]::GetTempPath(), "dseg-bench-n6-$PID.sock") }
$env:DSEG_ENDPOINT = $endpoint
$daemonArgs = @('daemon', '--endpoint', $endpoint, '--journal', $journal)
if ($Simulate) { $daemonArgs += @('--sim', 'stm32n6', '--no-usb') }
$daemonOut = [IO.Path]::Combine($logDir, "daemon-$stamp.out")
$daemonErr = [IO.Path]::Combine($logDir, "daemon-$stamp.err")
$daemon = Start-Process -FilePath $dseg -ArgumentList $daemonArgs -PassThru `
    -RedirectStandardOutput $daemonOut -RedirectStandardError $daemonErr
Start-Sleep -Milliseconds 1500
Write-Log "daemon pid $($daemon.Id) on $endpoint"

$probeId = $null
$serial = $null
$session = $null
try {
    # A probe named with -Probe is used whatever its kind; otherwise the bench looks for
    # the board's ST-LINK.
    $anyKind = $Probe -and -not $Simulate
    $listStep = if ($anyKind) { 'The probe is listed' } else { 'The ST-LINK is listed' }
    $listed = Test-Step $listStep {
        $answer = Invoke-Dseg 'probe.list'
        $wanted = if ($Simulate) { 'simulator' } else { 'st-link' }
        $candidates = @($answer.probes | Where-Object { $anyKind -or $_.kind -eq $wanted })
        if ($Probe) {
            $candidates = @($candidates | Where-Object { $_.probe -eq $Probe -or $_.serial -eq $Probe -or $_.probe -eq "probe:$Probe" })
        }
        $all = ($answer.probes | ForEach-Object { "$($_.probe) ($($_.kind))" }) -join ', '
        if ($anyKind) {
            Assert ($candidates.Count -ge 1) "no probe $Probe among the probes: $all. Check the cable, and that no other tool holds the probe."
        }
        Assert ($candidates.Count -ge 1) "no ST-LINK among the probes: $all. Check the cable, ST's driver, and that no other tool holds the ST-LINK."
        Assert ($candidates.Count -eq 1) "several ST-LINKs: $all; pick one with -Probe"
        $script:probeId = $candidates[0].probe
        $script:serial = $candidates[0].serial
        "$($candidates[0].probe) $($candidates[0].name), serial $($candidates[0].serial)"
    }
    if (-not $listed) { throw 'no probe to test' }

    $opened = Test-Step 'A session opens and finds an STM32N6' {
        # With the ELF, RTT finds its control block by symbol instead of searching RAM.
        $answer = Invoke-Dseg 'session.open' @{ probe = $probeId; speed_khz = $SpeedKhz; connect = 'attach'; image = $elf }
        $script:session = $answer.session
        Assert ($answer.chip.name -eq 'STM32N6') "the chip was identified as $($answer.chip.name)"
        Assert ([string]$answer.chip.core -match 'M55') "the core is $($answer.chip.core), not a Cortex-M55"
        $answer.summary
    }
    if (-not $opened) { throw 'no session' }

    Test-Step 'chip.info describes the N6' {
        $info = Invoke-Dseg 'chip.info'
        $core = $info.cores[0]
        Assert ([bool]$core.trustzone) 'TrustZone is not reported on the Cortex-M55'
        $ram = @($info.memory | Where-Object { $_.name -eq 'AXISRAM2' })
        Assert ($ram.Count -eq 1) 'AXISRAM2 is not in the memory map'
        "arch $($core.arch), fpu $($core.fpu), $($info.debug.breakpoints) breakpoints, $($info.debug.watchpoints) watchpoints, $(@($info.memory).Count) regions"
    } | Out-Null

    Test-Step 'SRAM writes read back (4 KiB)' {
        $bytes = New-Object byte[] 4096
        for ($i = 0; $i -lt $bytes.Length; $i++) { $bytes[$i] = [byte](($i * 7 + ($i -shr 8)) -band 0xFF) }
        $hex = ($bytes | ForEach-Object { $_.ToString('x2') }) -join ''
        Invoke-Dseg 'mem.write' @{ address = (Hex $scratch); hex = $hex } | Out-Null
        # mem.read answers at most 1 KiB inline.
        $got = ''
        for ($at = 0; $at -lt $bytes.Length; $at += 1024) {
            $back = Invoke-Dseg 'mem.read' @{ address = (Hex ($scratch + $at)); length = 1024; format = 'hex' }
            $got += ([string]$back.data) -replace '\s', ''
        }
        if ($got -ne $hex) {
            $at = 0
            while ($at -lt $got.Length -and $got[$at] -eq $hex[$at]) { $at++ }
            throw "byte $([int]($at / 2)) differs: read $($got.Substring($at - $at % 2, [Math]::Min(16, $got.Length - $at + $at % 2))), wrote $($hex.Substring($at - $at % 2, 16))"
        }
        "4096 bytes at $(Hex $scratch) match"
    } | Out-Null

    Test-Step 'SRAM throughput (64 KiB written and verified as a RAM image)' {
        # A raw binary that is not a program: flash.program writes and reads it back, and
        # with then=halt leaves the core halted without starting anything.
        $bytes = New-Object byte[] 65536
        (New-Object Random 6).NextBytes($bytes)
        $bin = [IO.Path]::Combine($logDir, "throughput-$stamp.bin")
        [IO.File]::WriteAllBytes($bin, $bytes)
        try {
            $answer = Invoke-Dseg 'flash.program' @{ image = $bin; base_address = (Hex $scratch); then = 'halt'; verify = $true; wait_ms = 60000 }
        } finally {
            Remove-Item $bin -ErrorAction SilentlyContinue
            Invoke-Dseg 'core.resume' | Out-Null
        }
        Assert ($answer.verified -eq $true) "the 64 KiB did not verify: $($answer.summary)"
        $ms = [Math]::Max(1, [long]$answer.duration_ms)
        '{0:n0} KiB/s for 64 KiB written and 64 KiB read back ({1} ms in the engine)' -f (2 * 65536 / 1.024 / $ms), $ms
    } | Out-Null

    Test-Step 'Halt, registers, one instruction step, resume' {
        $halt = Invoke-Dseg 'core.halt'
        Assert ($halt.state.run -eq 'halted') "the core is $($halt.state.run) after core.halt"
        $regs = Invoke-Dseg 'core.registers' @{ names = @('pc', 'sp', 'msp', 'xpsr', 'control') }
        $text = ($regs.registers | ForEach-Object { "$($_.name)=$($_.value)" }) -join ' '
        $step = Invoke-Dseg 'core.step' @{ mode = 'instruction' }
        Assert ($step.state.run -eq 'halted') "the core is $($step.state.run) after core.step"
        $after = $step.state.pc.address
        $resume = Invoke-Dseg 'core.resume'
        Assert ($resume.state.run -ne 'halted') 'the core did not resume'
        "$text; after a step pc=$after"
    } | Out-Null

    # RTT lines from here on come from the firmware loaded next. Lines read earlier, from
    # whatever program was running before (such as an earlier run's bench firmware), stay
    # behind this cursor.
    $cursor = (Invoke-Dseg 'rtt.read' @{ max_lines = 1 }).next_cursor

    $loaded = Test-Step 'The bench firmware loads into SRAM and starts' {
        $answer = Invoke-Dseg 'flash.program' @{ image = $elf; then = 'run'; verify = $true; wait_ms = 60000 }
        Assert ([string]$answer.summary -match 'into RAM') "not loaded into RAM: $($answer.summary)"
        Assert ($answer.verified -eq $true) 'the image did not verify'
        $answer.summary
    }

    if ($loaded) {
        Test-Step 'The firmware runs (BENCH_MAGIC by symbol, BENCH_COUNTER rises)' {
            $magic = Invoke-Dseg 'mem.read' @{ symbol = 'BENCH_MAGIC'; length = 4; format = 'hex' }
            $got = ([string]$magic.data) -replace '\s', ''
            Assert ($got -eq '0fb0364e') "BENCH_MAGIC reads $got, not 0fb0364e"
            $first = [long](Invoke-Dseg 'var.inspect' @{ expression = 'BENCH_COUNTER' }).value
            Start-Sleep -Milliseconds 300
            $second = [long](Invoke-Dseg 'var.inspect' @{ expression = 'BENCH_COUNTER' }).value
            Assert ($second -ne $first) "BENCH_COUNTER stayed at ${first}: the core is not running the firmware"
            "BENCH_COUNTER went from $first to $second in 300 ms"
        } | Out-Null

        Test-Step 'RTT lines arrive' {
            # Only the freshly loaded firmware prints these: it has echoed nothing yet.
            $start = Wait-RttLine 'n6-rtt-bench started|tick=\d+ counter=\d+ echoed=0' 15000 ([ref]$cursor)
            $tick = Wait-RttLine 'tick=\d+' 15000 ([ref]$cursor)
            "'$start' then '$tick'"
        } | Out-Null

        Test-Step 'A line sent on the down channel comes back' {
            Invoke-Dseg 'rtt.send' @{ text = 'hello-n6'; newline = $true } | Out-Null
            $echo = Wait-RttLine 'echo: hello-n6' 10000 ([ref]$cursor)
            "'$echo'"
        } | Out-Null

        Test-Step 'A breakpoint in the running loop halts the core' {
            Invoke-Dseg 'core.halt' | Out-Null
            $pc = Get-Register 'pc'
            $location = Hex $pc
            Invoke-Dseg 'breakpoint.set' @{ location = $location } | Out-Null
            try {
                Invoke-Dseg 'core.resume' | Out-Null
                $status = Wait-Run 'halted' 3000
                $reason = $status.state.halt_reason.kind
                $now = Get-Register 'pc'
                Assert ($now -eq $pc) "halted at $(Hex $now), not at the breakpoint $location"
                "halted at $location ($reason)"
            } finally {
                Invoke-Dseg 'breakpoint.clear' @{ all = $true } | Out-Null
                Invoke-Dseg 'core.resume' | Out-Null
            }
        } | Out-Null
    } else {
        foreach ($name in @('The firmware runs', 'RTT lines arrive', 'A line sent on the down channel comes back', 'A breakpoint in the running loop halts the core')) {
            Skip-Step $name 'the firmware did not load'
        }
    }

    Test-Step 'The session closes and leaves the firmware running' {
        $answer = Invoke-Dseg 'session.close' @{ session = $session }
        $script:session = $null
        $answer.summary
    } | Out-Null
} catch {
    Write-Host "Stopped early: $($_.Exception.Message)" -ForegroundColor Red
    Write-Log "stopped early: $($_.Exception.Message)"
} finally {
    if ($session) {
        try { Invoke-Dseg 'session.close' @{ session = $session } | Out-Null } catch { Write-Log "closing the session: $($_.Exception.Message)" }
    }
    Stop-Process -Id $daemon.Id -ErrorAction SilentlyContinue
    Start-Sleep -Milliseconds 500
}

# The standalone RTT tools open the probe themselves, now that the daemon is gone.
if ($Simulate) {
    Skip-Step 'dseg rtt shows the tick lines' 'needs the board'
    Skip-Step 'dseg rtt send gets its echo back' 'needs the board'
} elseif ($serial) {
    Test-Step 'dseg rtt shows the tick lines' {
        # Windows PowerShell turns a native command's redirected stderr into errors.
        $ErrorActionPreference = 'Continue'
        $output = & $dseg rtt --probe $serial --elf $elf --until '/tick=/' --duration 20s --no-record --no-color 2>&1
        $code = $LASTEXITCODE
        $text = ($output | Out-String).Trim()
        Write-Log $text
        Assert ($code -eq 0) "dseg rtt exited with $code`: $text"
        ($output | Where-Object { "$_" -match 'tick=' } | Select-Object -First 1 | Out-String).Trim()
    } | Out-Null
    Test-Step 'dseg rtt send gets its echo back' {
        $ErrorActionPreference = 'Continue'
        $output = & $dseg rtt send --probe $serial --elf $elf 'ping-n6' --expect '/echo: ping-n6/' --timeout 10s 2>&1
        $code = $LASTEXITCODE
        $text = ($output | Out-String).Trim()
        Write-Log $text
        Assert ($code -eq 0) "dseg rtt send exited with $code`: $text"
        $text
    } | Out-Null
}

$results | ConvertTo-Json -Depth 4 | Set-Content -Path $resultsFile -Encoding UTF8
Write-Host ""
$results | Format-Table -AutoSize -Wrap Check, Result, Ms, Detail | Out-String -Width 200 | Write-Host
$failed = @($results | Where-Object { $_.Result -eq 'FAIL' }).Count
$passed = @($results | Where-Object { $_.Result -eq 'PASS' }).Count
Write-Host "$passed passed, $failed failed. Log: $log"
Write-Log "$passed passed, $failed failed"
if ($failed -gt 0) { exit 1 }
exit 0
