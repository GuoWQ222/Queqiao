# The screen tabs test on one Windows PC: queqiao-viewer --listen --screen-tabs-test and queqiao-agent --connect over
# 127.0.0.1, both in the console user's desktop session (one-off scheduled tasks, as run_m2_local.ps1), the agent with
# administrator rights to add a virtual screen (Queqiao's display driver installed). A virtual screen is added and
# shown, another screen shown, the added one put in a window of its own as its tab dragged off is (its floating bar
# tested there: seen on top; its own control center, an opacity of its own, a session setting chosen there; that
# screen's resolution there and back; the session's picture size reaching it; full screen on and off), back, and
# taken away again. Skipped when the PC was used in the last -MinIdle seconds. Reports, the session window's picture
# and that window's open control center in -Out.
# -ActualSize instead: the session window made smaller than the picture, "Actual size (1:1)" chosen (the picture
# cropped, scroll bars beside it), the bottom bar's thumb dragged and its track clicked, then "Fit the window"
# (queqiao-viewer --actual-size-test); pictures of the window in -Out.
# Usage: scripts\run_tabs_local.ps1 [-Bin target\release] [-Out <folder>] [-Seconds 70] [-MinIdle 120] [-ActualSize]
# Last line: TABS_PASS, TABS_FAIL <why> or TABS_SKIP <why>.
param(
    [string]$Bin = (Join-Path (Split-Path -Parent $PSScriptRoot) 'target\release'),
    [string]$Out = (Join-Path (Split-Path -Parent $PSScriptRoot) 'target\probe\tabs_local'),
    [int]$Seconds = 70,
    [int]$MinIdle = 120,
    [string]$Address = '127.0.0.1:47119',
    [switch]$ActualSize
)
$ErrorActionPreference = 'Stop'
New-Item -ItemType Directory -Force $Out | Out-Null
$dir = $Out
foreach ($program in (Join-Path $Bin 'queqiao-viewer.exe'), (Join-Path $Bin 'queqiao-agent.exe')) {
    if (-not (Test-Path -LiteralPath $program)) { "TABS_FAIL $program is missing"; return }
}
$consoleUser = (Get-CimInstance Win32_ComputerSystem).UserName
if (-not $consoleUser) { 'TABS_SKIP nobody is logged on at the console'; return }

function Start-SessionTask([string]$Name, [string]$Exe, [string]$Arguments, [string]$Level = 'Limited') {
    $action = New-ScheduledTaskAction -Execute $Exe -Argument $Arguments -WorkingDirectory $dir
    $principal = New-ScheduledTaskPrincipal -UserId $consoleUser -LogonType Interactive -RunLevel $Level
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
Start-SessionTask 'Queqiao-TabsTest-Idle' 'powershell.exe' "-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File `"$idleScript`""
$null = Wait-SessionTask 'Queqiao-TabsTest-Idle' 30
$idleMs = [long](Get-Content $idleFile -ErrorAction SilentlyContinue | Select-Object -First 1)
"the person's last input: $([math]::Round($idleMs / 1000)) s ago"
if (-not (Test-Path $idleFile)) { 'TABS_SKIP no idle time from the session'; return }
if ($idleMs -lt $MinIdle * 1000) { "TABS_SKIP the PC was used $([math]::Round($idleMs / 1000)) s ago (under $MinIdle s)"; return }

Remove-Item -Path (Join-Path $dir '*.report.txt'), (Join-Path $dir '*.bmp') -ErrorAction SilentlyContinue
# --mute: both on this PC (the agent's sound would be played and captured again).
$test = if ($ActualSize) { 'actual-size' } else { 'screen-tabs' }
Start-SessionTask 'Queqiao-TabsTest-Viewer' (Join-Path $Bin 'queqiao-viewer.exe') "--listen $Address --seconds $Seconds --report `"$dir\viewer.report.txt`" --$test-test `"$dir`" --width 1280 --mute"
Start-Sleep -Milliseconds 800
Start-SessionTask 'Queqiao-TabsTest-Agent' (Join-Path $Bin 'queqiao-agent.exe') "--connect $Address --seconds $Seconds --report `"$dir\agent.report.txt`"" 'Highest'
$agentResult = Wait-SessionTask 'Queqiao-TabsTest-Agent' ($Seconds + 90)
$viewerResult = Wait-SessionTask 'Queqiao-TabsTest-Viewer' 30
"agent exit $agentResult, viewer exit $viewerResult"
foreach ($program in 'agent', 'viewer') {
    "=== $program"
    $report = Join-Path $dir "$program.report.txt"
    if (Test-Path $report) { Get-Content $report -Encoding UTF8 | Where-Object { $_ -match 'screen tabs|actual size test|bar test|window of its own|dragged off|back in the session|window for screen|bar:|overlay|full screen|virtual screen|RESULT|ended:|connected after|StreamScreen|track' } } else { "no report" }
}
$viewerReport = Join-Path $dir 'viewer.report.txt'
$verdictLine = if ($ActualSize) { 'actual size test: .*: (PASS|FAIL)$' } else { 'screen tabs test: (PASS|FAIL)' }
$verdict = @(Get-Content $viewerReport -Encoding UTF8 -ErrorAction SilentlyContinue | Where-Object { $_ -match $verdictLine })
if ($verdict.Count -and $verdict[-1] -match 'PASS') { 'TABS_PASS' } else { "TABS_FAIL $($verdict[-1])" }
