# Runs a test script without showing it: on a desktop of its own, which no monitor displays, so its windows never
# appear, never take the focus and never see the real mouse or keyboard. Windows PowerShell 5.1.
#   scripts\headless.ps1 scripts\smoke.ps1
#   scripts\headless.ps1 scripts\budgets.ps1 -Runs 9
# Prints what the script prints and exits with its code. Programs the script leaves running are ended with it.
# Real input and the foreground do not exist there: smoke.ps1 sees FILEBOX_HEADLESS and skips what needs them.
# shortcut: the clipboard is the session's, so smoke's 'commandbar' still borrows it for a moment; a window that
# another program opens for the script (explorer.exe, a COM server) shows on the normal desktop.
# No [Parameter()] here: it would refuse the script's own options instead of leaving them in $args.
param([string]$Script = $(throw 'usage: headless.ps1 <script.ps1> [its options]'))
$ErrorActionPreference = 'Stop'
$Script = (Resolve-Path $Script).Path
Add-Type @'
using System; using System.ComponentModel; using System.IO; using System.IO.Pipes; using System.Runtime.InteropServices; using System.Text; using System.Threading;
public static class Hidden {
  [StructLayout(LayoutKind.Sequential, CharSet=CharSet.Unicode)] struct STARTUPINFO {
    public int cb; public string reserved, desktop, title; public int x, y, w, h, cx, cy, fill, flags; public short show, cb2; public IntPtr p2, stdin, stdout, stderr; }
  [StructLayout(LayoutKind.Sequential)] struct PROCESS_INFORMATION { public IntPtr process, thread; public int pid, tid; }
  [DllImport("user32.dll", CharSet=CharSet.Unicode, SetLastError=true)] static extern IntPtr CreateDesktopW(string name, IntPtr device, IntPtr mode, uint flags, uint access, IntPtr sa);
  [DllImport("user32.dll")] static extern bool CloseDesktop(IntPtr h);
  [DllImport("kernel32.dll", CharSet=CharSet.Unicode, SetLastError=true)] static extern bool CreateProcessW(string app, StringBuilder cmd, IntPtr pa, IntPtr ta, bool inherit, uint flags, IntPtr env, string dir, ref STARTUPINFO si, out PROCESS_INFORMATION pi);
  [DllImport("kernel32.dll", CharSet=CharSet.Unicode, SetLastError=true)] static extern IntPtr CreateJobObjectW(IntPtr sa, string name);
  [DllImport("kernel32.dll", SetLastError=true)] static extern bool AssignProcessToJobObject(IntPtr job, IntPtr process);
  [DllImport("kernel32.dll")] static extern bool TerminateProcess(IntPtr process, uint code);
  [DllImport("kernel32.dll")] static extern bool TerminateJobObject(IntPtr job, uint code);
  [DllImport("kernel32.dll", SetLastError=true)] static extern bool SetInformationJobObject(IntPtr job, int cls, byte[] info, int size);
  [DllImport("kernel32.dll")] static extern uint ResumeThread(IntPtr h);
  [DllImport("kernel32.dll")] static extern uint WaitForSingleObject(IntPtr h, uint ms);
  [DllImport("kernel32.dll")] static extern bool GetExitCodeProcess(IntPtr h, out int code);
  [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr h);
  [DllImport("kernel32.dll")] static extern uint GetOEMCP();
  static IntPtr desktop, job, process; static Thread end;
  // Starts `cmd` on the hidden desktop; the reader gives its output and ends when it and all it started are gone.
  public static StreamReader Start(string name, string cmd, string dir) {
    desktop = CreateDesktopW(name, IntPtr.Zero, IntPtr.Zero, 0, 0x10000000 /* GENERIC_ALL */, IntPtr.Zero);
    if (desktop == IntPtr.Zero) throw new Win32Exception();
    job = CreateJobObjectW(IntPtr.Zero, null);
    // JOBOBJECT_EXTENDED_LIMIT_INFORMATION with JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: Ctrl+C here ends the run too.
    var limits = new byte[IntPtr.Size == 8 ? 144 : 112]; BitConverter.GetBytes(0x2000).CopyTo(limits, 16);
    if (job == IntPtr.Zero || !SetInformationJobObject(job, 9, limits, limits.Length)) throw new Win32Exception();
    var pipe = new AnonymousPipeServerStream(PipeDirection.In, HandleInheritability.Inheritable);
    var si = new STARTUPINFO { desktop = name, flags = 0x100 /* STARTF_USESTDHANDLES */ }; si.cb = Marshal.SizeOf(si);
    si.stdout = si.stderr = pipe.ClientSafePipeHandle.DangerousGetHandle();
    PROCESS_INFORMATION pi;
    // Suspended until it is in the job; no console window.
    if (!CreateProcessW(null, new StringBuilder(cmd), IntPtr.Zero, IntPtr.Zero, true, 0x08000004, IntPtr.Zero, dir, ref si, out pi)) throw new Win32Exception();
    pipe.DisposeLocalCopyOfClientHandle();
    if (!AssignProcessToJobObject(job, pi.process)) { var e = new Win32Exception(); TerminateProcess(pi.process, 1); throw e; }
    process = pi.process; ResumeThread(pi.thread); CloseHandle(pi.thread);
    end = new Thread(() => { WaitForSingleObject(process, 0xFFFFFFFF); TerminateJobObject(job, 1); }); end.IsBackground = true; end.Start();
    return new StreamReader(pipe, Encoding.GetEncoding((int)GetOEMCP()));
  }
  // Ends what still runs (nothing after a normal end; everything after Ctrl+C) and gives the script's exit code.
  public static int Finish(bool done) {
    if (!done) TerminateJobObject(job, 1);
    end.Join();
    int code; GetExitCodeProcess(process, out code); CloseHandle(process); CloseHandle(job); CloseDesktop(desktop); return code;
  }
}
'@
$line = "powershell.exe -NoProfile -ExecutionPolicy Bypass -File `"$Script`""
foreach ($a in $args) { $line += ' "' + ([string]$a -replace '(\\*)"', '$1$1\"' -replace '(\\+)$', '$1$1') + '"' }
$env:FILEBOX_HEADLESS = '1'
try { $out = [Hidden]::Start("filebox-test-$PID", $line, (Get-Location).ProviderPath) } finally { Remove-Item Env:FILEBOX_HEADLESS }
$done = $false
try {
  while (-not $done) {
    $read = $out.ReadLineAsync()
    while (-not $read.Wait(200)) {}  # in steps, so that Ctrl+C is noticed while the script is silent
    if ($null -eq $read.Result) { $done = $true } else { $read.Result }
  }
} finally { $code = [Hidden]::Finish($done) }
exit $code
