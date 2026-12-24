# filebox performance budgets (#48). Windows PowerShell 5.1. Times three things from outside the process and
# exits 1 when a median is over its budget, else 0:
#   start  process start to the window's first paint, on an empty folder                 (-StartMs, default 400)
#   list   an open window sent to %TEMP%\filebox-bench (100,000 empty files, made once if missing, shared with
#          smoke.ps1) until the load finishes and its list holds every file             (-ListMs, default 400)
#   idle   CPU time of the process over -IdleSeconds (default 10) once that listing settled, in % of one core
#                                                                                        (-IdlePct, default 0.5)
#   churn  a scratch folder on screen while a file is created and deleted in it nonstop for -ChurnSeconds (default 10):
#          finished reloads per second, from filebox.loads; zero reloads fails     (-ChurnPerSec, default 1)
#          (the app reloads at most once a second, main.rs change_gate, so 10 s allow about 10)
#   ui     the slowest message the window's UI thread handled over that whole session (five 100k loads, idle, churn),
#          from filebox.slowest / filebox.slowestmsg (watchdog.rs `timed`)  (-UiMs, default 100)
# The churn and UI defaults are the issue's budgets (#48), not measured multiples.
# The defaults are about twice the medians measured on 2026-11-11 (scripts\bench-results.md: start 185-195 ms,
# list 181-185 ms, idle 0.0 %; the CPU counter's 15.6 ms tick is 0.16 % of 10 s, so 0.5 % is three ticks).
#   -Exe <path>  the filebox.exe to test (default target\release\filebox.exe)
#   -Runs <n>    timed runs per budget after one warm-up (default 5)
#   -Focus       brings the window to the front for the idle sample (the budget is for a focused window); it takes
#                the foreground, so use it only on a machine nobody is typing on
# Both are read from window properties the app sets on its main window (instance.rs: filebox.painted = tick count
# of the first paint, filebox.loads = finished folder loads, filebox.loadtick = tick count of the last one), not
# from titles. Budgets are parameters: CI passes looser values, e.g. -StartMs 1500 -ListMs 1500 -IdlePct 2.
# The budgets were measured on a 12-core laptop; a shared CI runner is slower, so pass looser values there.
# Safety: the app runs on a scratch %APPDATA% and %LOCALAPPDATA%, scratch install folder and scratch registry base, is driven only by
# window messages to its own window and is killed by pid. No input is sent.
# To run it while you use the PC: scripts\headless.ps1 scripts\budgets.ps1 (a hidden desktop).
param([string]$Exe = (Join-Path (Split-Path $PSScriptRoot -Parent) 'target\release\filebox.exe'),
  [int]$Runs = 5, [double]$StartMs = 400, [double]$ListMs = 400, [double]$IdlePct = 0.5, [int]$IdleSeconds = 10, [switch]$Focus,
  [double]$ChurnPerSec = 1, [int]$ChurnSeconds = 10, [double]$UiMs = 100)
$ErrorActionPreference = 'Stop'
[Threading.Thread]::CurrentThread.CurrentCulture = [Globalization.CultureInfo]::InvariantCulture
if (-not (Test-Path $Exe)) { Write-Output "FAIL exe missing: $Exe"; exit 1 }
$Exe = (Resolve-Path $Exe).Path
Add-Type @'
using System; using System.Runtime.InteropServices;
public static class B {
  public delegate bool EP(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] static extern bool EnumWindows(EP f, IntPtr l);
  [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern IntPtr FindWindowEx(IntPtr p, IntPtr a, string cls, string t);
  [DllImport("user32.dll")] public static extern IntPtr SendMessage(IntPtr h, uint m, IntPtr w, IntPtr l);
  [DllImport("user32.dll", CharSet=CharSet.Unicode, EntryPoint="SendMessageW")] public static extern IntPtr SendText(IntPtr h, uint m, IntPtr w, string l);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern IntPtr GetProp(IntPtr h, string name);
  public static long Prop(IntPtr h, string name) { return GetProp(h, name).ToInt64(); }
  [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr h, uint m, IntPtr w, IntPtr l);
  [DllImport("user32.dll")] public static extern IntPtr GetDlgItem(IntPtr h, int id);
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  // The visible top-level window of process `pid` that has painted (the app marks it).
  public static IntPtr OfProcess(uint pid) {
    IntPtr found = IntPtr.Zero;
    EnumWindows((h, l) => { uint p; GetWindowThreadProcessId(h, out p); if (p == pid && IsWindowVisible(h) && GetProp(h, "filebox.painted") != IntPtr.Zero) { found = h; return false; } return true; }, IntPtr.Zero);
    return found;
  }
}
'@

$Scratch = Join-Path $env:TEMP "filebox-budgets-$PID"
$Empty = Join-Path $Scratch 'empty'
New-Item -ItemType Directory -Path $Empty, "$Scratch\appdata", "$Scratch\local" -Force | Out-Null
$Big = Join-Path $env:TEMP 'filebox-bench'
if (-not (Test-Path $Big)) {
  Write-Host 'creating 100,000 files ...'
  New-Item -ItemType Directory -Path $Big -Force | Out-Null
  for ($i = 0; $i -lt 100000; $i++) { [IO.File]::WriteAllText((Join-Path $Big ('file{0:D6}.txt' -f $i)), '') }
}
$BigN = @([IO.Directory]::EnumerateFileSystemEntries($Big)).Count

function Start-Filebox($folder) {
  $psi = New-Object Diagnostics.ProcessStartInfo $Exe
  $psi.Arguments = '"' + $folder + '"'; $psi.UseShellExecute = $false
  $psi.EnvironmentVariables['APPDATA'] = "$Scratch\appdata"
  $psi.EnvironmentVariables['LOCALAPPDATA'] = "$Scratch\local"
  $psi.EnvironmentVariables['FILEBOX_INSTALL_DIR'] = "$Scratch\install\app"
  $psi.EnvironmentVariables['FILEBOX_REG_BASE'] = "Software\filebox-test\budgets-$PID"
  $psi
}
function Stop-Filebox($p) { try { if (-not $p.HasExited) { $p.Kill(); $null = $p.WaitForExit(3000) } } catch {} }
function Median($v) { $s = @($v | Sort-Object); if ($s.Count -eq 0) { return -1 }; if ($s.Count % 2) { $s[($s.Count - 1) / 2] } else { ($s[$s.Count / 2 - 1] + $s[$s.Count / 2]) / 2 } }
$results = @()
function Judge($name, $values, $budget, $unit) {
  $m = Median $values
  $ok = $m -ge 0 -and $m -le $budget
  $script:results += $ok
  Write-Output ("{0} {1}: median {2:N1} {3} (budget {4} {3}; runs {5})" -f $(if ($ok) { 'PASS' } else { 'FAIL' }), $name, $m, $unit, $budget, (($values | ForEach-Object { '{0:N0}' -f $_ }) -join ', '))
}

try {
  # start: busy-polls, like bench-vs-explorer.ps1, so the poll interval adds nothing to the time.
  $start = @()
  for ($i = 0; $i -le $Runs; $i++) {
    $psi = Start-Filebox $Empty
    $sw = [Diagnostics.Stopwatch]::StartNew(); $p = [Diagnostics.Process]::Start($psi)
    try {
      $ms = -1
      while ($sw.ElapsedMilliseconds -lt 10000) {
        $w = [B]::OfProcess([uint32]$p.Id)
        if ($w -ne [IntPtr]::Zero -and [B]::Prop($w, 'filebox.painted') -ne 0) { $ms = $sw.Elapsed.TotalMilliseconds; break }
      }
    } finally { Stop-Filebox $p }
    if ($i -gt 0 -and $ms -ge 0) { $start += $ms }
    Start-Sleep -Milliseconds 700
  }
  Judge 'start' $start $StartMs 'ms'

  # list: one window, sent to the big folder and back to the empty one; the clock runs from Enter (CMD_ENTER 7) in
  # the address Edit (ID_ADDR 100, shown by CMD_ADDRESS 5) until filebox.loads goes up and LVM_GETITEMCOUNT = every file.
  $p = [Diagnostics.Process]::Start((Start-Filebox $Empty))
  try {
    $main = [IntPtr]::Zero; $sw = [Diagnostics.Stopwatch]::StartNew()
    while ($main -eq [IntPtr]::Zero -and $sw.ElapsedMilliseconds -lt 10000) { $main = [B]::OfProcess([uint32]$p.Id) }
    if ($main -eq [IntPtr]::Zero) { throw 'no filebox window within 10 s' }
    Start-Sleep -Milliseconds 1000
    $list = [B]::FindWindowEx($main, [IntPtr]::Zero, 'SysListView32', [NullString]::Value)
    function Go($path, $n) {
      $null = [B]::PostMessage($main, 0x111, [IntPtr]5, [IntPtr]::Zero); Start-Sleep -Milliseconds 300
      $null = [B]::SendText([B]::GetDlgItem($main, 100), 0x0C, [IntPtr]::Zero, $path)
      $loads = [B]::Prop($main, 'filebox.loads')
      $sw = [Diagnostics.Stopwatch]::StartNew(); $null = [B]::PostMessage($main, 0x111, [IntPtr]7, [IntPtr]::Zero)
      while ([B]::Prop($main, 'filebox.loads') -le $loads -or [int][B]::SendMessage($list, 0x1004, [IntPtr]::Zero, [IntPtr]::Zero) -ne $n) {
        if ($sw.ElapsedMilliseconds -gt 30000) { return -1 }
      }
      $sw.Elapsed.TotalMilliseconds
    }
    $list100k = @()
    for ($i = 0; $i -le $Runs; $i++) {
      $ms = Go $Big $BigN
      if ($i -gt 0 -and $ms -ge 0) { $list100k += $ms }
      $null = Go $Empty 0; Start-Sleep -Milliseconds 700
    }
    Judge "list ($BigN files)" $list100k $ListMs 'ms'

    # idle: the big folder on screen, nothing happening.
    $null = Go $Big $BigN
    if ($Focus) { $null = [B]::SetForegroundWindow($main) }
    Start-Sleep -Seconds 2
    $p.Refresh(); $cpu0 = $p.TotalProcessorTime; $sw = [Diagnostics.Stopwatch]::StartNew()
    Start-Sleep -Seconds $IdleSeconds
    $p.Refresh(); $pct = ($p.TotalProcessorTime - $cpu0).TotalMilliseconds / $sw.Elapsed.TotalMilliseconds * 100
    Write-Host "idle sample: foreground ours=$([B]::GetForegroundWindow() -eq $main)"
    Judge 'idle CPU' @($pct) $IdlePct '% of a core'

    # churn: a folder of its own on screen, one file written and deleted over and over for -ChurnSeconds; reloads are
    # the finished loads (filebox.loads) counted at the end of the churn. None at all fails too: then the churn was
    # not seen, and the budget would pass for the wrong reason.
    $Churn = Join-Path $Scratch 'churn'
    New-Item -ItemType Directory -Path $Churn -Force | Out-Null
    $null = Go $Churn 0
    Start-Sleep -Milliseconds 1500
    $loads0 = [B]::Prop($main, 'filebox.loads'); $changes = 0
    $sw = [Diagnostics.Stopwatch]::StartNew()
    while ($sw.Elapsed.TotalSeconds -lt $ChurnSeconds) {
      $f = Join-Path $Churn ('churn{0}.txt' -f ($changes % 20))
      [IO.File]::WriteAllText($f, 'x'); [IO.File]::Delete($f); $changes += 2
    }
    $reloads = [B]::Prop($main, 'filebox.loads') - $loads0; $secs = $sw.Elapsed.TotalSeconds
    Write-Host ("churn: {0} creates and deletes in {1:N1} s, {2} reloads" -f $changes, $secs, $reloads)
    Judge 'churn reloads' @($(if ($reloads -gt 0) { $reloads / $secs } else { -1 })) $ChurnPerSec 'reloads/s'

    # UI thread: the slowest message the window's pump handled in this whole session (five 100k loads, idle, churn),
    # from filebox.slowest (ms) and filebox.slowestmsg ((message << 32) | wParam), set by watchdog::timed.
    $slow = [B]::Prop($main, 'filebox.slowest'); $sm = [B]::Prop($main, 'filebox.slowestmsg')
    Write-Host ("slowest UI-thread message: 0x{0:X4} wParam 0x{1:X} ({2} ms)" -f ($sm -shr 32), ($sm -band 4294967295), $slow)
    Judge 'slowest UI-thread message' @($(if ($slow -gt 0) { $slow } else { -1 })) $UiMs 'ms'
  } finally { Stop-Filebox $p }
} catch { Write-Output "FAIL budgets: $($_.Exception.Message)"; $results += $false }
finally {
  Start-Sleep -Milliseconds 300
  # The watchdog's hang lines (all builds) and slow lines (debug builds) name the message and operation behind a FAIL.
  Get-ChildItem $Scratch -Recurse -Filter filebox.log -ErrorAction SilentlyContinue | ForEach-Object { Get-Content $_.FullName } |
    Select-String -Pattern 'hang:|slow:' | ForEach-Object { Write-Host "app log: $($_.Line)" }
  Remove-Item $Scratch -Recurse -Force -ErrorAction SilentlyContinue
  Remove-Item -LiteralPath "HKCU:\Software\filebox-test\budgets-$PID" -Recurse -Force -ErrorAction SilentlyContinue
}
if ($results -contains $false -or $results.Count -lt 5) { exit 1 }
exit 0
