#Requires -Version 5.1
<#
.SYNOPSIS
Bench-tests `dseg gdb` with GDB on an STM32N6570-DK through the board's own STLINK-V3EC.

.DESCRIPTION
Starts a private dseg daemon and `dseg gdb` on the board, then drives arm-none-eabi-gdb
through its machine interface (GDB/MI), the way IDEs such as VS Code with Cortex-Debug
do, and prints a table of results at the end:

  1. GDB connects and reads the target description and the N6 memory map.
  2. `load` writes the bench firmware (firmware/) into SRAM and it verifies.
  3. `monitor reset halt` starts the program again from its vector table, without a
     reset, which would close the N6's debug access until a power cycle.
  4. `run` with a breakpoint on main stops there.
  5. Variables read by symbol, and an agent shares the target: it reads memory while
     GDB holds control, and its resume is refused.
  6. A watchpoint on BENCH_COUNTER stops the core when the firmware writes it.
  7. Instruction steps move PC; continue and interrupt (as an IDE's pause) stop with
     SIGINT while the firmware still counts.
  8. A fault (an undefined instruction) stops with SIGSEGV, `monitor fault` explains
     it, and `monitor reset halt` recovers.
  9. 64 KiB written and read back through GDB, timed.
 10. GDB detaches and the firmware keeps running and printing over RTT.

Only SRAM is written, never flash or fuses, and the chip is never reset. Run
bench.ps1 first, or without -SkipBuild, so that dseg and the firmware are built.

.PARAMETER Gdb
arm-none-eabi-gdb to drive. Left out, the first one on PATH. Give the full path when an
old GDB comes first on PATH; GDB 10 or later is known to work.

.PARAMETER Probe
The ST-LINK to use: its probe id from `dseg call probe.list` or its serial number. Left
out, the only ST-LINK plugged in.

.PARAMETER Port
TCP port for `dseg gdb`.

.PARAMETER SpeedKhz
SWD clock in kHz.

.PARAMETER SkipBuild
Use the dseg and firmware builds already in place.

.PARAMETER Simulate
Run against a simulated STM32N6 instead of the board, to try the script without
hardware. The simulator runs no firmware, so checks that need it running fail.

.EXAMPLE
.\bench\stm32n6\gdb.ps1 -Gdb 'C:\Program Files (x86)\Arm GNU Toolchain arm-none-eabi\13.2 Rel1\bin\arm-none-eabi-gdb.exe'
#>
[CmdletBinding()]
param(
    [string]$Gdb,
    [string]$Probe,
    [int]$Port = 3333,
    [int]$SpeedKhz = 8000,
    [switch]$SkipBuild,
    [switch]$Simulate
)

$ErrorActionPreference = 'Stop'

# Pipe JSON to dseg as UTF-8 without a byte order mark.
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
$log = [IO.Path]::Combine($logDir, "gdb-$stamp.log")
$journal = [IO.Path]::Combine($logDir, "gdb-journal-$stamp.jsonl")
$resultsFile = [IO.Path]::Combine($logDir, "gdb-$stamp.json")

# SRAM the checks use: AXISRAM2 above the firmware image (0x34180400, a few KiB) and below
# its stack (top 0x341FFD00).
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
        Stop-Core
        $false
    }
}

# Records each named check as skipped, for checks that could not run.
function Add-Skipped([string[]]$Names, [string]$Why) {
    foreach ($name in $Names) {
        $results.Add([pscustomobject]@{ Check = $name; Result = 'SKIP'; Ms = 0; Detail = $Why })
        Write-Host "   SKIP  $name ($Why)" -ForegroundColor Yellow
        Write-Log "SKIP $name ($Why)"
    }
}

# After a failed check, stops the core if GDB left it running, so that the next check
# starts from a stopped core. Only a core GDB says is running is interrupted: for one that
# is stopped, or after GDB detached, an interrupt would only wait for a stop that never
# comes.
function Stop-Core {
    if (-not $script:mi -or $script:mi.HasExited) { return }
    try {
        $threads = Send-Mi '-thread-info' 5000 -AllowError
        if ($threads.Record -notmatch 'state="running"|while the target is running') { return }
        $r = Send-Mi '-exec-interrupt' 5000 -AllowError
        if ($r.Class -eq 'done') { Wait-Stopped 5000 | Out-Null }
    } catch {
        Write-Log "stopping the core after a failure: $($_.Exception.Message)"
    }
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
    $logged = if ($text.Length -gt 2000) { $text.Substring(0, 2000) + "`n..." } else { $text }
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

# --- GDB/MI -------------------------------------------------------------------------------

$script:mi = $null
$script:miToken = 100
$script:miPending = $null
$script:miAsync = New-Object System.Collections.Generic.List[string]

# Text cut to $Max characters, for logs and messages.
function Limit-Text([string]$Text, [int]$Max = 300) {
    if ($Text.Length -le $Max) { return $Text }
    $Text.Substring(0, $Max) + "... ($($Text.Length) characters)"
}

# The next line GDB prints, or $null when none comes within $TimeoutMs. A read that times
# out stays pending for the next call.
function Read-MiLine([int]$TimeoutMs) {
    if ($null -eq $script:miPending) {
        $script:miPending = $script:mi.StandardOutput.ReadLineAsync()
    }
    if (-not $script:miPending.Wait($TimeoutMs)) { return $null }
    $line = $script:miPending.Result
    $script:miPending = $null
    if ($null -eq $line) { throw 'GDB exited' }
    Write-Log "mi<< $(Limit-Text $line)"
    $line
}

# Unquotes a GDB/MI C string.
function ConvertFrom-MiString([string]$Quoted) {
    $s = $Quoted
    if ($s.StartsWith('"')) { $s = $s.Substring(1) }
    if ($s.EndsWith('"')) { $s = $s.Substring(0, $s.Length - 1) }
    $s.Replace('\n', "`n").Replace('\t', "`t").Replace('\"', '"').Replace('\\', '\')
}

# Sends one MI command and waits for its result record. Returns an object with the result
# class (done, running, connected, error, exit), the record, and the console and log
# output that came with it. Async records (*stopped and the like) are kept for
# Wait-Stopped. An error result throws unless -AllowError.
function Send-Mi([string]$Command, [int]$TimeoutMs = 30000, [switch]$AllowError) {
    $script:miToken++
    $token = $script:miToken
    # A stop that arrived before a command that lets the core run is not its stop.
    if ($Command.StartsWith('-exec-')) { $script:miAsync.Clear() }
    Write-Log "mi>> $token$(Limit-Text $Command)"
    $script:mi.StandardInput.WriteLine("$token$Command")
    $script:mi.StandardInput.Flush()
    $console = New-Object System.Text.StringBuilder
    $deadline = (Get-Date).AddMilliseconds($TimeoutMs)
    while ($true) {
        $left = [int]($deadline - (Get-Date)).TotalMilliseconds
        if ($left -le 0) { throw "GDB did not answer '$(Limit-Text $Command 80)' within $($TimeoutMs / 1000) s" }
        $line = Read-MiLine $left
        if ($null -eq $line) { continue }
        if ($line.StartsWith("$token^")) {
            $class = ($line.Substring("$token^".Length) -split ',', 2)[0]
            $result = [pscustomobject]@{ Class = $class; Record = $line; Console = $console.ToString() }
            if ($class -eq 'error' -and -not $AllowError) {
                $msg = if ($line -match 'msg="((?:[^"\\]|\\.)*)"') { ConvertFrom-MiString $Matches[1] } else { $line }
                throw "GDB refused '$(Limit-Text $Command 80)': $msg $($console.ToString().Trim())"
            }
            return $result
        }
        if ($line -match '^[~@&]"') {
            [void]$console.Append((ConvertFrom-MiString $line.Substring(1)))
        } elseif ($line -match '^[*=]') {
            $script:miAsync.Add($line)
        }
    }
}

# A console command, through -interpreter-exec. Returns what it printed.
function Invoke-GdbConsole([string]$Command, [int]$TimeoutMs = 30000, [switch]$AllowError) {
    $quoted = $Command.Replace('\', '\\').Replace('"', '\"')
    $r = Send-Mi "-interpreter-exec console `"$quoted`"" $TimeoutMs -AllowError:$AllowError
    $r.Console
}

# Waits for the core to stop and returns the *stopped record.
function Wait-Stopped([int]$TimeoutMs = 15000) {
    $deadline = (Get-Date).AddMilliseconds($TimeoutMs)
    while ($true) {
        for ($i = 0; $i -lt $script:miAsync.Count; $i++) {
            $record = $script:miAsync[$i]
            if ($record.StartsWith('*stopped')) {
                $script:miAsync.RemoveRange(0, $i + 1)
                return $record
            }
        }
        $script:miAsync.Clear()
        $left = [int]($deadline - (Get-Date)).TotalMilliseconds
        if ($left -le 0) { throw "the core did not stop within $($TimeoutMs / 1000) s" }
        $line = Read-MiLine $left
        if ($null -ne $line -and $line -match '^[*=]') { $script:miAsync.Add($line) }
    }
}

# Evaluates an expression and returns GDB's value text.
function Get-MiValue([string]$Expression) {
    $r = Send-Mi "-data-evaluate-expression `"$Expression`""
    if ($r.Record -match 'value="((?:[^"\\]|\\.)*)"') { return ConvertFrom-MiString $Matches[1] }
    throw "no value for $Expression in $($r.Record)"
}

function Get-MiNumber([string]$Expression) {
    $text = Get-MiValue $Expression
    if ($text -match '^(0x[0-9a-fA-F]+)') { return [Convert]::ToInt64($Matches[1].Substring(2), 16) }
    if ($text -match '^(-?\d+)') { return [long]$Matches[1] }
    throw "$Expression is '$text', not a number"
}

function Get-StopField([string]$Record, [string]$Field) {
    if ($Record -match "$Field=`"((?:[^`"\\]|\\.)*)`"") { return ConvertFrom-MiString $Matches[1] }
    $null
}

# --- Setup ----------------------------------------------------------------------------------

Write-Log "STM32N6 GDB bench, $(Get-Date -Format o)"
Write-Log "repo $repo"
Write-Host "Log: $log"

if (-not $Gdb) {
    $found = Get-Command 'arm-none-eabi-gdb' -ErrorAction SilentlyContinue
    if (-not $found) { $found = Get-Command 'gdb-multiarch' -ErrorAction SilentlyContinue }
    if (-not $found) { throw 'no arm-none-eabi-gdb on PATH: give one with -Gdb' }
    $Gdb = $found.Source
}
$gdbVersion = (& $Gdb --version | Select-Object -First 1)
Write-Log "gdb $Gdb : $gdbVersion"
Write-Host "GDB: $gdbVersion"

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
    $ErrorActionPreference = 'Continue'
    & git -C $repo rev-parse --short HEAD 2>$null
}
Write-Log "commit $commit"

# A daemon of our own, so an older one left running cannot answer.
$endpoint = if ($onWindows) { "dseg-gdb-n6-$PID" } else { [IO.Path]::Combine([IO.Path]::GetTempPath(), "dseg-gdb-n6-$PID.sock") }
$env:DSEG_ENDPOINT = $endpoint
$daemonArgs = @('daemon', '--endpoint', $endpoint, '--journal', $journal)
if ($Simulate) { $daemonArgs += @('--sim', 'stm32n6', '--no-usb') }
$daemonOut = [IO.Path]::Combine($logDir, "gdb-daemon-$stamp.out")
$daemonErr = [IO.Path]::Combine($logDir, "gdb-daemon-$stamp.err")
$daemon = Start-Process -FilePath $dseg -ArgumentList $daemonArgs -PassThru `
    -RedirectStandardOutput $daemonOut -RedirectStandardError $daemonErr
Start-Sleep -Milliseconds 1500
Write-Log "daemon pid $($daemon.Id) on $endpoint"

$server = $null
$session = $null
$serverErr = [IO.Path]::Combine($logDir, "gdb-server-$stamp.err")
try {
    # The probe, as bench.ps1 finds it.
    $answer = Invoke-Dseg 'probe.list'
    $wanted = if ($Simulate) { 'simulator' } else { 'st-link' }
    $candidates = @($answer.probes | Where-Object { $_.kind -eq $wanted })
    if ($Probe) {
        $candidates = @($candidates | Where-Object { $_.probe -eq $Probe -or $_.serial -eq $Probe -or $_.probe -eq "probe:$Probe" })
    }
    $all = ($answer.probes | ForEach-Object { "$($_.probe) ($($_.kind))" }) -join ', '
    if ($candidates.Count -ne 1) { throw "need exactly one ST-LINK, found: $all; pick one with -Probe" }
    $probeId = $candidates[0].probe

    # `dseg gdb` opens the session on the probe, attaching without a reset, and serves it.
    $serverArgs = @('gdb', '--endpoint', $endpoint, '--probe', $probeId, '--image', $elf, '--port', "$Port", '--speed-khz', "$SpeedKhz", '--as', 'app')
    $serverOut = [IO.Path]::Combine($logDir, "gdb-server-$stamp.out")
    $server = Start-Process -FilePath $dseg -ArgumentList $serverArgs -PassThru `
        -RedirectStandardOutput $serverOut -RedirectStandardError $serverErr
    $deadline = (Get-Date).AddSeconds(20)
    while (-not ((Test-Path $serverErr) -and ((Get-Content $serverErr -Raw) -match 'serving'))) {
        if ($server.HasExited) { throw "dseg gdb exited: $(Get-Content $serverErr -Raw)" }
        if ((Get-Date) -gt $deadline) { throw "dseg gdb is not serving after 20 s: $(Get-Content $serverErr -Raw)" }
        Start-Sleep -Milliseconds 200
    }
    $status = Invoke-Dseg 'session.status'
    $session = $status.state.session
    # Needed at the end, to close the session and let go of the ST-LINK cleanly.
    if (-not $session) { throw 'session.status named no session' }
    Write-Log "dseg gdb pid $($server.Id): $((Get-Content $serverErr -Raw).Trim())"

    # GDB on the machine interface, as IDEs run it, with the firmware's symbols.
    $psi = New-Object Diagnostics.ProcessStartInfo
    $psi.FileName = $Gdb
    $psi.Arguments = '--interpreter=mi2 -nx -q "' + $elf + '"'
    $psi.UseShellExecute = $false
    $psi.RedirectStandardInput = $true
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.CreateNoWindow = $true
    $script:mi = [Diagnostics.Process]::Start($psi)
    $script:mi.StandardError.ReadToEndAsync() | Out-Null
    Send-Mi '-gdb-set mi-async on' | Out-Null
    Send-Mi '-gdb-set confirm off' | Out-Null
    Send-Mi '-gdb-set pagination off' | Out-Null
    Send-Mi '-gdb-set remotetimeout 10' | Out-Null
    # C expressions: the firmware is Rust, but these checks use only its no_mangle symbols.
    Send-Mi '-gdb-set language c' | Out-Null

    $entry = Get-MiNumber '(unsigned int)&reset'
    $stackTop = Get-MiNumber '(unsigned int)&_stack_top'
    $mainAddress = Get-MiNumber '(unsigned int)&main'
    # The checks that start from the core stopped at main, skipped when it does not get there.
    $mainChecks = @(
        'Variables by symbol, and an agent shares the target',
        'A watchpoint stops the core when the firmware writes BENCH_COUNTER',
        'Instruction steps, then continue and interrupt',
        'A fault stops with SIGSEGV, monitor fault explains it, and a restart recovers'
    )
    Write-Log ("entry {0} stack {1} main {2}" -f (Hex $entry), (Hex $stackTop), (Hex $mainAddress))

    $connected = Test-Step 'GDB connects and reads the N6 memory map' {
        $r = Send-Mi "-target-select extended-remote localhost:$Port" 20000
        Assert ($r.Class -eq 'connected') "GDB did not connect: $($r.Record)"
        $mem = Invoke-GdbConsole 'info mem'
        Assert ($mem -match '0x34100000\s+0x34200000\s+rw') "AXISRAM2 is not in GDB's memory map: $mem"
        Assert ($mem -notmatch '0x34200000\s+0x34300000') "AXISRAM3, which needs power first, is in the map: $mem"
        $names = Send-Mi '-data-list-register-names'
        Assert ($names.Record -match '"msp"' -and $names.Record -match '"control"') "the core registers are missing: $($names.Record)"
        $regions = @([regex]::Matches($mem, '(?m)^\d+\s+y')).Count
        "connected; $regions memory regions; registers include msp, psp, control and the FPU's"
    }
    if (-not $connected) { throw 'GDB could not connect' }

    $loaded = Test-Step 'load writes the firmware into SRAM and it verifies' {
        $timer = [Diagnostics.Stopwatch]::StartNew()
        Send-Mi '-target-download' 60000 | Out-Null
        $ms = $timer.ElapsedMilliseconds
        $compare = Invoke-GdbConsole 'compare-sections' 60000
        Assert ($compare -notmatch 'MIS-MATCHED') "compare-sections found a difference: $compare"
        Assert ($compare -match 'matched') "compare-sections printed nothing useful: $compare"
        $pc = Get-MiNumber '$pc'
        Assert ($pc -eq $entry) "PC is $(Hex $pc) after load, not the entry point $(Hex $entry)"
        $sections = @([regex]::Matches($compare, 'matched')).Count
        "loaded in $ms ms; $sections section(s) match; PC at the entry point $(Hex $entry)"
    }

    if ($loaded) {
        Test-Step 'monitor reset halt starts the program again without a reset' {
            # Somewhere else first, so that the restart has to move PC and SP.
            Send-Mi "-data-evaluate-expression `"`$pc = $(Hex $mainAddress)`"" | Out-Null
            $said = Invoke-GdbConsole 'monitor reset halt'
            Assert ($said -match 'without a reset') "monitor reset did not restart from the vector table: $said"
            Invoke-GdbConsole 'flushregs' | Out-Null
            $pc = Get-MiNumber '$pc'
            $sp = Get-MiNumber '$msp'
            Assert ($pc -eq $entry) "PC is $(Hex $pc), not the entry point $(Hex $entry)"
            Assert ($sp -eq $stackTop) "MSP is $(Hex $sp), not the initial stack pointer $(Hex $stackTop)"
            $vtor = Get-MiNumber '*(unsigned int *)0xE000ED08'
            $first = ($said -split "`n" | Where-Object { $_.Trim() } | Select-Object -First 1).Trim()
            "PC $(Hex $pc), MSP $(Hex $sp), VTOR $(Hex $vtor): $first"
        } | Out-Null

        $atMain = Test-Step 'run with a breakpoint on main stops there' {
            $bkpt = Send-Mi '-break-insert main'
            $mainAt = Get-StopField $bkpt.Record 'addr'
            $r = Send-Mi '-exec-run' 30000
            Assert ($r.Class -eq 'running') "run answered $($r.Record)"
            $stop = Wait-Stopped 15000
            $reason = Get-StopField $stop 'reason'
            $func = Get-StopField $stop 'func'
            $addr = Get-StopField $stop 'addr'
            Assert ($reason -eq 'breakpoint-hit') "stopped for '$reason', not the breakpoint: $stop"
            # The first line of a Rust main is often code inlined from another function, and
            # GDB names the frame after that function (core::ptr::write_volatile, say), so
            # the stop counts as main's when it is where GDB put main's breakpoint.
            Assert ($func -eq 'main' -or ($mainAt -and $addr -eq $mainAt)) "stopped in '$func' at $addr, not at main's breakpoint ($mainAt): $stop"
            Send-Mi '-break-delete' | Out-Null
            "stopped at main ($addr)"
        }

        if ($atMain) {
            Test-Step $mainChecks[0] {
                $magic = Get-MiNumber '*(unsigned int *)&BENCH_MAGIC'
                Assert ($magic -eq 0x4E36B00F) "BENCH_MAGIC reads $(Hex $magic)"
                # GDB holds control: an agent reads, but may not resume.
                $agentRead = Invoke-Dseg 'mem.read' @{ symbol = 'BENCH_MAGIC'; length = 4; format = 'hex' }
                $refused = $false
                try { Invoke-Dseg 'core.resume' | Out-Null } catch { $refused = $_.Exception.Message }
                Assert ([bool]$refused) "an agent resumed the core while GDB held control"
                $state = (Invoke-Dseg 'session.status').state.run
                Assert ($state -eq 'halted') "the core is $state after the agent's refused resume"
                "BENCH_MAGIC $(Hex $magic); the agent read $(([string]$agentRead.data) -replace '\s','') and its resume was refused: $refused"
            } | Out-Null

            Test-Step $mainChecks[1] {
                $before = Get-MiNumber '*(unsigned int *)&BENCH_COUNTER'
                Send-Mi '-break-watch "*(unsigned int *)&BENCH_COUNTER"' | Out-Null
                Send-Mi '-exec-continue' | Out-Null
                $stop = Wait-Stopped 10000
                $reason = Get-StopField $stop 'reason'
                Assert ($reason -eq 'watchpoint-trigger') "stopped for '$reason', not the watchpoint: $stop"
                $after = Get-MiNumber '*(unsigned int *)&BENCH_COUNTER'
                Send-Mi '-break-delete' | Out-Null
                Assert ($after -eq $before + 1) "BENCH_COUNTER went from $before to $after"
                "stopped by the watchpoint as BENCH_COUNTER went from $before to $after"
            } | Out-Null

            Test-Step $mainChecks[2] {
                $pc0 = Get-MiNumber '$pc'
                Send-Mi '-exec-step-instruction' | Out-Null
                Wait-Stopped 5000 | Out-Null
                Send-Mi '-exec-step-instruction' | Out-Null
                Wait-Stopped 5000 | Out-Null
                $pc1 = Get-MiNumber '$pc'
                Assert ($pc1 -ne $pc0) "PC stayed at $(Hex $pc0) after two steps"
                $count0 = Get-MiNumber '*(unsigned int *)&BENCH_COUNTER'
                Send-Mi '-exec-continue' | Out-Null
                Start-Sleep -Milliseconds 1000
                Send-Mi '-exec-interrupt' | Out-Null
                $stop = Wait-Stopped 5000
                $signal = Get-StopField $stop 'signal-name'
                Assert ($signal -eq 'SIGINT') "the interrupt stopped with '$signal': $stop"
                $count1 = Get-MiNumber '*(unsigned int *)&BENCH_COUNTER'
                Assert ($count1 -gt $count0) "BENCH_COUNTER stayed at $count0 while running"
                "stepped $(Hex $pc0) to $(Hex $pc1); ran 1 s and paused with SIGINT, BENCH_COUNTER $count0 to $count1"
            } | Out-Null

            Test-Step $mainChecks[3] {
                # UDF #0 in scratch SRAM: an undefined instruction, with no bus access.
                Send-Mi "-data-write-memory-bytes $(Hex $scratch) 00de00de" | Out-Null
                Send-Mi "-data-evaluate-expression `"`$pc = $(Hex $scratch)`"" | Out-Null
                Send-Mi '-exec-continue' | Out-Null
                $stop = Wait-Stopped 5000
                $signal = Get-StopField $stop 'signal-name'
                Assert ($signal -eq 'SIGSEGV') "the fault stopped with '$signal': $stop"
                $why = Invoke-GdbConsole 'monitor fault'
                Assert ($why -match 'UNDEFINSTR|undefined instruction') "monitor fault did not name the undefined instruction: $why"
                $said = Invoke-GdbConsole 'monitor reset halt'
                Assert ($said -match 'without a reset') "monitor reset halt: $said"
                Invoke-GdbConsole 'flushregs' | Out-Null
                Send-Mi '-exec-continue' | Out-Null
                Start-Sleep -Milliseconds 500
                $state = (Invoke-Dseg 'session.status').state.run
                Assert ($state -eq 'running') "the core is $state after the restart, not running"
                Send-Mi '-exec-interrupt' | Out-Null
                Wait-Stopped 5000 | Out-Null
                $first = ($why -split "`n" | Where-Object { $_.Trim() } | Select-Object -First 1).Trim()
                "SIGSEGV; monitor fault: '$first'; restarted and running again"
            } | Out-Null
        } else {
            Add-Skipped $mainChecks 'run did not stop at main'
        }

        Test-Step 'SRAM throughput through GDB (64 KiB written and read back)' {
            $bytes = New-Object byte[] 65536
            (New-Object Random 6).NextBytes($bytes)
            $hex = -join ($bytes | ForEach-Object { $_.ToString('x2') })
            $timer = [Diagnostics.Stopwatch]::StartNew()
            Send-Mi "-data-write-memory-bytes $(Hex $scratch) $hex" 60000 | Out-Null
            $writeMs = $timer.ElapsedMilliseconds
            $timer.Restart()
            $r = Send-Mi "-data-read-memory-bytes $(Hex $scratch) 65536" 60000
            $readMs = $timer.ElapsedMilliseconds
            $back = if ($r.Record -match 'contents="([0-9a-f]*)"') { $Matches[1] } else { '' }
            Assert ($back -eq $hex) "the 64 KiB read back differs ($($back.Length / 2) bytes came back)"
            '{0:n0} KiB/s written ({1} ms), {2:n0} KiB/s read ({3} ms)' -f (65536 / 1.024 / [Math]::Max(1, $writeMs)), $writeMs, (65536 / 1.024 / [Math]::Max(1, $readMs)), $readMs
        } | Out-Null
    } else {
        Add-Skipped (@('monitor reset halt starts the program again without a reset', 'run with a breakpoint on main stops there') + $mainChecks + @('SRAM throughput through GDB (64 KiB written and read back)')) 'load failed'
    }

    Test-Step 'GDB detaches and the firmware keeps running' {
        $cursor = (Invoke-Dseg 'rtt.read' @{ max_lines = 1 }).next_cursor
        Send-Mi '-target-detach' | Out-Null
        $state = (Invoke-Dseg 'session.status').state.run
        Assert ($state -ne 'halted') "the core is still halted after GDB detached"
        $first = (Invoke-Dseg 'var.inspect' @{ expression = 'BENCH_COUNTER' }).value
        Start-Sleep -Milliseconds 300
        $second = (Invoke-Dseg 'var.inspect' @{ expression = 'BENCH_COUNTER' }).value
        Assert ($second -ne $first) "BENCH_COUNTER stayed at $first after the detach"
        # rtt.read answers as soon as any line arrives, and the first may be the firmware's
        # start-up line rather than a tick, so read until a tick comes or 6 s pass.
        $waited = [Diagnostics.Stopwatch]::StartNew()
        $tick = $null
        while (-not $tick -and $waited.ElapsedMilliseconds -lt 6000) {
            $left = [Math]::Max(1, 6000 - [int]$waited.ElapsedMilliseconds)
            $read = Invoke-Dseg 'rtt.read' @{ cursor = $cursor; wait_ms = $left; max_lines = 20 }
            $tick = $read.lines | Where-Object { [string]$_.text -match 'tick=' } | Select-Object -First 1
            $cursor = $read.next_cursor
        }
        Assert ([bool]$tick) 'no RTT tick line within 6 s of the detach'
        "running: BENCH_COUNTER $first then $second; RTT '$($tick.text)'"
    } | Out-Null
} catch {
    Write-Host "Stopped early: $($_.Exception.Message)" -ForegroundColor Red
    Write-Log "stopped early: $($_.Exception.Message)"
} finally {
    if ($script:mi -and -not $script:mi.HasExited) {
        try { Send-Mi '-gdb-exit' 5000 -AllowError | Out-Null } catch { }
        if (-not $script:mi.WaitForExit(3000)) { $script:mi.Kill() }
    }
    # Close the session through the daemon before stopping it, so the ST-LINK is let go
    # cleanly and the firmware keeps running.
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
Write-Log "$passed passed, $failed failed"
if ($failed -gt 0) { exit 1 }
exit 0
