# Game controllers end to end on one PC: queqiao-viewer --listen --gamepad-test and queqiao-agent --connect over
# 127.0.0.1, both in the console user's desktop session (one-off scheduled tasks, as run_m2_local.ps1, without its input
# test: nothing moves the pointer or types). Meanwhile gamepad_probe --watch reads XInput in this (SSH) session and
# checks that the viewer's controller states showed as a game sees them. Skipped when the PC was used recently. Needs
# ViGEmBus, and the programs in -Bin: queqiao-viewer.exe, queqiao-agent.exe and examples\gamepad_probe.exe
# (cargo build --release -p queqiao-input --example gamepad_probe). Reports and the watch in -Out.
# Usage: scripts\run_gamepad_local.ps1 [-Bin target\release] [-Out <folder>] [-Seconds 14] [-MinIdle 120]
# Last line: PADTEST_PASS, PADTEST_FAIL <why> or PADTEST_SKIP <why>.
param(
    [string]$Bin = (Join-Path (Split-Path -Parent $PSScriptRoot) 'target\release'),
    [string]$Out = (Join-Path (Split-Path -Parent $PSScriptRoot) 'target\probe\gamepad_local'),
    [int]$Seconds = 14,
    [int]$MinIdle = 120,
    [string]$Address = '127.0.0.1:47118'
)
$ErrorActionPreference = 'Stop'
New-Item -ItemType Directory -Force $Out | Out-Null
$dir = $Out
$probe = Join-Path $Bin 'examples\gamepad_probe.exe'
foreach ($program in (Join-Path $Bin 'queqiao-viewer.exe'), (Join-Path $Bin 'queqiao-agent.exe'), $probe) {
    if (-not (Test-Path -LiteralPath $program)) { "PADTEST_FAIL $program is missing"; return }
}
$consoleUser = (Get-CimInstance Win32_ComputerSystem).UserName
if (-not $consoleUser) { 'PADTEST_SKIP nobody is logged on at the console'; return }

function Start-SessionTask([string]$Name, [string]$Exe, [string]$Arguments) {
    $action = New-ScheduledTaskAction -Execute $Exe -Argument $Arguments -WorkingDirectory $dir
    $principal = New-ScheduledTaskPrincipal -UserId $consoleUser -LogonType Interactive -RunLevel Limited
    $settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit (New-TimeSpan -Seconds ($Seconds + 120)) -Priority 4
    Register-ScheduledTask -TaskName $Name -Action $action -Principal $principal -Settings $settings -Force | Out-Null
    Start-ScheduledTask -TaskName $Name
}

function Wait-SessionTask([string]$Name, [int]$TimeoutSec) {
    $deadline = (Get-Date).AddSeconds($TimeoutSec)
    do {
        Start-Sleep -Milliseconds 300
        $result = (Get-ScheduledTaskInfo -TaskName $Name).LastTaskResult
        $state = (Get-ScheduledTask -TaskName $Name).State
        $busy = ($state -eq 'Running') -or ($result -eq 267009) -or ($result -eq 267011)
    } while ($busy -and (Get-Date) -lt $deadline)
    if ($busy) { Stop-ScheduledTask -TaskName $Name; $result = 'timeout' }
    Unregister-ScheduledTask -TaskName $Name -Confirm:$false
    $result
}

# How long the person has not touched this PC (GetLastInputInfo, in their session).
$idleFile = Join-Path $dir 'idle.txt'
Remove-Item $idleFile -ErrorAction SilentlyContinue
$idleScript = Join-Path $dir 'idle.ps1'
Set-Content -Path $idleScript -Encoding ASCII -Value @'
Add-Type -TypeDefinition 'using System; using System.Runtime.InteropServices; public static class QqIdle { [StructLayout(LayoutKind.Sequential)] struct L { public uint Size; public uint Time; } [DllImport("user32.dll")] static extern bool GetLastInputInfo(ref L l); public static long Ms() { L l = new L(); l.Size = 8; GetLastInputInfo(ref l); return (long)(uint)((uint)Environment.TickCount - l.Time); } }'
[QqIdle]::Ms() | Set-Content -Path (Join-Path $PSScriptRoot 'idle.txt')
'@
Start-SessionTask 'Queqiao-PadTest-Idle' 'powershell.exe' "-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File `"$idleScript`""
$null = Wait-SessionTask 'Queqiao-PadTest-Idle' 30
$idleMs = [long](Get-Content $idleFile -ErrorAction SilentlyContinue | Select-Object -First 1)
"the person's last input: $([math]::Round($idleMs / 1000)) s ago"
if (-not (Test-Path $idleFile)) { 'PADTEST_SKIP no idle time from the session'; return }
if ($idleMs -lt $MinIdle * 1000) { "PADTEST_SKIP the PC was used $([math]::Round($idleMs / 1000)) s ago (under $MinIdle s)"; return }

Remove-Item -Path (Join-Path $dir '*.report.txt'), (Join-Path $dir 'watch.txt') -ErrorAction SilentlyContinue
$watch = Start-Process -FilePath $probe -ArgumentList "--watch $($Seconds + 12)" -RedirectStandardOutput (Join-Path $dir 'watch.txt') -NoNewWindow -PassThru
Start-Sleep -Milliseconds 500
# --mute: both on this PC (the agent's sound would be played and captured again).
Start-SessionTask 'Queqiao-PadTest-Viewer' (Join-Path $Bin 'queqiao-viewer.exe') "--listen $Address --seconds $Seconds --report `"$dir\viewer.report.txt`" --gamepad-test --width 960 --mute"
Start-Sleep -Milliseconds 800
Start-SessionTask 'Queqiao-PadTest-Agent' (Join-Path $Bin 'queqiao-agent.exe') "--connect $Address --seconds $Seconds --report `"$dir\agent.report.txt`""
$agentResult = Wait-SessionTask 'Queqiao-PadTest-Agent' ($Seconds + 90)
$viewerResult = Wait-SessionTask 'Queqiao-PadTest-Viewer' 30
$watch.WaitForExit(60000) | Out-Null
"agent exit $agentResult, viewer exit $viewerResult"
foreach ($program in 'agent', 'viewer') {
    "=== $program"
    $report = Join-Path $dir "$program.report.txt"
    if (Test-Path $report) { Get-Content $report -Encoding UTF8 | Where-Object { $_ -match 'game controller|connected after|RESULT|ended|inject|first picture' } } else { "no report" }
}
'=== XInput'
$watched = @(Get-Content (Join-Path $dir 'watch.txt') -ErrorAction SilentlyContinue)
$watched
if ($watched[-1] -eq 'GAMEPAD_WATCH_PASS') { 'PADTEST_PASS' } else { "PADTEST_FAIL $($watched[-1])" }
