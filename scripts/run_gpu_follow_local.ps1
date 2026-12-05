# A window that comes to a screen another GPU shows draws there (gpu_follow.rs), on one PC with two GPUs and one
# monitor: a test viewer and a test agent over 127.0.0.1 in the logged-on user's session (one-off scheduled tasks, as
# run_m2_local.ps1), the viewer with QUEQIAO_FORCE=gpu:other: 4 s in it is taken for being on a screen of the other
# GPU, 8 s in for being back. The pictures must go on after each move. No input is sent.
# Usage (test build, cargo build-test): scripts\run_gpu_follow_local.ps1 [-Bin target\release] [-Seconds 16]
# Prints the viewer's lines about the moves, the frames shown each second, and GPU_FOLLOW_PASS or GPU_FOLLOW_FAIL.
param(
    [string]$Bin = (Join-Path (Split-Path -Parent $PSScriptRoot) 'target\release'),
    [string]$Out = (Join-Path (Split-Path -Parent $PSScriptRoot) 'target\probe\gpu_follow'),
    [int]$Seconds = 16,
    [string]$Address = '127.0.0.1:47111'
)
$ErrorActionPreference = 'Stop'
$consoleUser = (Get-CimInstance Win32_ComputerSystem).UserName
if (-not $consoleUser) { 'GPU_FOLLOW_FAIL nobody is logged on at the console'; return }
$gpus = @(Get-CimInstance Win32_VideoController | Where-Object { $_.Name -match 'NVIDIA|AMD|Radeon|Intel' })
if ($gpus.Count -lt 2) { "GPU_FOLLOW_SKIP one GPU here ($($gpus.Name -join ', '))"; return }
New-Item -ItemType Directory -Force $Out | Out-Null
Remove-Item -Path "$Out\*.txt" -ErrorAction SilentlyContinue

function Start-SessionTask([string]$Name, [string]$Exe, [string]$Arguments, [string]$Environment) {
    # QUEQIAO_FORCE goes through cmd /c set ... when given (a scheduled task has no environment of its own).
    if ($Environment) {
        $action = New-ScheduledTaskAction -Execute 'cmd.exe' -Argument "/c set QUEQIAO_FORCE=$Environment&& `"$Exe`" $Arguments"
    } else {
        $action = New-ScheduledTaskAction -Execute $Exe -Argument $Arguments -WorkingDirectory (Split-Path -Parent $Exe)
    }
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

# --mute: viewer and agent on one PC (the agent's sound would go round).
$viewerArgs = "--listen $Address --seconds $Seconds --report `"$Out\viewer.txt`" --width 960 --mute"
$agentArgs = "--connect $Address --seconds $Seconds --report `"$Out\agent.txt`""
Start-SessionTask 'Queqiao-GpuFollow-Viewer' (Join-Path $Bin 'queqiao-viewer.exe') $viewerArgs 'gpu:other'
Start-Sleep -Milliseconds 800
Start-SessionTask 'Queqiao-GpuFollow-Agent' (Join-Path $Bin 'queqiao-agent.exe') $agentArgs ''
$agentResult = Wait-SessionTask 'Queqiao-GpuFollow-Agent' ($Seconds + 90)
$viewerResult = Wait-SessionTask 'Queqiao-GpuFollow-Viewer' 30
"agent exit $agentResult, viewer exit $viewerResult"
$report = Join-Path $Out 'viewer.txt'
if (-not (Test-Path -LiteralPath $report)) { "GPU_FOLLOW_FAIL no viewer report at $report"; return }
$lines = Get-Content -LiteralPath $report -Encoding UTF8
$lines | Where-Object { $_ -match 'the window is on a screen|decoder|present:|arrival course|frames received|error' }
# Frames shown each second (the course's "Mbit/s@shown" pieces): some after the first move and after the second.
$course = ($lines | Where-Object { $_ -match '^arrival course' } | Select-Object -First 1) -replace '^[^:]*:\s*', ''
$shown = @($course -split '\s+' | Where-Object { $_ -match '@' } | ForEach-Object { [int](($_ -split '@')[1] -replace '[^0-9]', '') })
$moves = @($lines | Where-Object { $_ -match 'drawing there now' }).Count
$between = ($shown | Select-Object -Skip 5 -First 2 | Measure-Object -Sum).Sum
$after = ($shown | Select-Object -Skip 9 | Measure-Object -Sum).Sum
"moves $moves, shown between the moves $between, after the second $after"
if ($viewerResult -eq 0 -and $moves -eq 2 -and $between -gt 0 -and $after -gt 0) { 'GPU_FOLLOW_PASS' } else { 'GPU_FOLLOW_FAIL' }
