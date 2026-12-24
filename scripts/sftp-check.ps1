# Live SFTP check: a copy of the exe (in a folder whose path has a space) on a scratch profile, against the OpenSSH
# server in scripts\sftp-server\ run in a local Docker context and published on 127.0.0.1 only. Run it through
# scripts\headless.ps1: it drives the window with messages and MSAA only, no real keyboard or mouse input. It borrows
# the clipboard for Copy and Paste and puts back what was there.
# Checks: the first-connection question shows the server's SHA-256 fingerprint and Yes trusts it; the password goes
# through filebox's own prompt; the folder lists with hostile names left out; a subfolder opens; a copy out has the
# server's hash; a folder copy marks its files; a paste uploads and a paste over a file replaces it; rename, delete and
# new folder reach the server; in dual pane the second pane browses on the same session, a Paste there is listed
# there after the focus moved, Shift+F5/F7 are refused, and closing its tab leaves the first working; beside a local
# folder Shift+F5 is refused both ways and Ctrl+C/Ctrl+V copy both ways; Rename several, Duplicates, Disk usage, Copy
# SHA-256 and Tags do nothing on it; with a second server, closing its tab ends only its ssh.exe; killing filebox
# ends its ssh.exe; a server whose key changed is refused with no question, and so is one known only by a key of
# another type; closing the window while the server is frozen mid-upload ends filebox and its ssh.exe within
# seconds; no file of the scratch profile holds the password; an SFTP folder's view is not written to folders.txt and
# recent.txt keeps its address without a password.
# Prints SKIP with the reason and exits 0 when ssh.exe or the Docker context is missing. Exits 1 on any FAIL.
# The password and the server are made at run time and thrown away; nothing secret is in the repo.
param([string]$Exe = (Join-Path $PSScriptRoot '..\target\release\filebox.exe'), [string]$Context = 'kiri', [string]$Keep)
$ErrorActionPreference = 'Continue'
$Ssh = Join-Path $env:SystemRoot 'System32\OpenSSH\ssh.exe'
if (-not (Test-Path $Ssh)) { 'SKIP sftp: Windows'' OpenSSH Client is not installed'; exit 0 }
& docker --context $Context version --format '{{.Server.Version}}' *> $null
if ($LASTEXITCODE -ne 0) { "SKIP sftp: Docker context '$Context' is not reachable"; exit 0 }
Add-Type -ReferencedAssemblies Accessibility @'
using System; using System.Collections.Generic; using System.Diagnostics; using System.Runtime.InteropServices; using System.Text; using Accessibility;
public static class S {
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern IntPtr FindWindowEx(IntPtr p, IntPtr a, string c, string t);
  [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr h, uint m, IntPtr w, IntPtr l);
  [DllImport("user32.dll", EntryPoint="SendMessageW")] public static extern IntPtr Send(IntPtr h, uint m, IntPtr w, IntPtr l);
  [DllImport("user32.dll", CharSet=CharSet.Unicode, EntryPoint="SendMessageW")] public static extern IntPtr SendText(IntPtr h, uint m, IntPtr w, string l);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern int GetWindowText(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern int GetClassName(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll", CharSet=CharSet.Unicode, EntryPoint="SendMessageW")] static extern IntPtr GetText(IntPtr h, uint m, IntPtr n, StringBuilder s);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  delegate bool Cb(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] static extern bool EnumWindows(Cb cb, IntPtr l);
  [DllImport("user32.dll")] static extern bool EnumChildWindows(IntPtr p, Cb cb, IntPtr l);
  [DllImport("oleacc.dll")] static extern int AccessibleObjectFromWindow(IntPtr h, uint id, ref Guid iid, [MarshalAs(UnmanagedType.Interface)] out object o);
  public static string Text(IntPtr h) { var s = new StringBuilder(4096); GetWindowText(h, s, 4096); return s.ToString(); }
  public static string Cls(IntPtr h) { var s = new StringBuilder(256); GetClassName(h, s, 256); return s.ToString(); }
  public static string EditText(IntPtr h) { var s = new StringBuilder(4096); GetText(h, 0x0D, (IntPtr)4096, s); return s.ToString(); }
  static bool IsFilebox(uint pid) { try { return Process.GetProcessById((int)pid).ProcessName.Equals("filebox", StringComparison.OrdinalIgnoreCase); } catch { return false; } }
  // A visible top-level window of class `cls`: of process `pid` (mine), or of any other filebox process (the askpass
  // prompt ssh.exe starts).
  public static IntPtr Top(string cls, uint pid, bool mine) {
    IntPtr found = IntPtr.Zero;
    EnumWindows((h, l) => { uint p; GetWindowThreadProcessId(h, out p); if (IsWindowVisible(h) && Cls(h) == cls && (mine ? p == pid : p != pid && IsFilebox(p))) { found = h; return false; } return true; }, IntPtr.Zero);
    return found;
  }
  public static uint Pid(IntPtr h) { uint p; GetWindowThreadProcessId(h, out p); return p; }
  public static IntPtr MainOf(uint pid) {
    IntPtr found = IntPtr.Zero;
    EnumWindows((h, l) => { uint p; GetWindowThreadProcessId(h, out p); if (p == pid && Cls(h) == "FileboxMain") { found = h; return false; } return true; }, IntPtr.Zero);
    return found;
  }
  public static IntPtr Child(IntPtr h, string cls) {
    IntPtr found = IntPtr.Zero;
    EnumChildWindows(h, (c, l) => { if (Cls(c) == cls) { found = c; return false; } return true; }, IntPtr.Zero);
    return found;
  }
  public static string AllText(IntPtr h) {
    var sb = new StringBuilder(Text(h));
    EnumChildWindows(h, (c, l) => { sb.Append(" | ").Append(Text(c)); return true; }, IntPtr.Zero);
    return sb.ToString();
  }
  static IAccessible Acc(IntPtr h) { Guid g = new Guid("618736E0-3C3D-11CF-810C-00AA00389B71"); object o; return AccessibleObjectFromWindow(h, 0xFFFFFFFC, ref g, out o) == 0 ? o as IAccessible : null; }
  public static string AccName(IntPtr h) { var a = Acc(h); try { return a == null ? "" : (a.get_accName(0) ?? "") + " " + (a.get_accValue(0) ?? ""); } catch { return ""; } }
  // Every visible top-level window of process `pid`, as class [text], for a failure's detail.
  public static string Windows(uint pid) {
    var sb = new StringBuilder();
    EnumWindows((h, l) => { uint p; GetWindowThreadProcessId(h, out p); if (p == pid && IsWindowVisible(h)) sb.Append(Cls(h)).Append(" [").Append(AllText(h)).Append("] "); return true; }, IntPtr.Zero);
    return sb.ToString();
  }
  public static string[] Names(IntPtr list) {
    var a = Acc(list); var r = new List<string>(); if (a == null) return r.ToArray();
    for (int i = 1; i <= a.accChildCount; i++) { try { r.Add(a.get_accName(i) ?? ""); } catch { r.Add(""); } }
    return r.ToArray();
  }
  [DllImport("kernel32.dll")] static extern IntPtr OpenProcess(uint a, bool inherit, uint pid);
  [DllImport("kernel32.dll")] static extern IntPtr VirtualAllocEx(IntPtr p, IntPtr a, UIntPtr n, uint t, uint pr);
  [DllImport("kernel32.dll")] static extern bool VirtualFreeEx(IntPtr p, IntPtr a, UIntPtr n, uint t);
  [DllImport("kernel32.dll")] static extern bool WriteProcessMemory(IntPtr p, IntPtr a, byte[] b, UIntPtr n, out UIntPtr w);
  [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr h);
  // LVM_SETITEMSTATE in the list's process: row i (-1 every row) takes `state` in the bits of `mask` (1 focused, 2 selected).
  public static void SetState(IntPtr list, int i, int state, int mask) {
    uint pid; GetWindowThreadProcessId(list, out pid);
    IntPtr p = OpenProcess(0x0008 | 0x0020, false, pid);
    IntPtr mem = VirtualAllocEx(p, IntPtr.Zero, (UIntPtr)88, 0x3000, 0x04);
    var b = new byte[88]; UIntPtr n;
    BitConverter.GetBytes(8).CopyTo(b, 0); BitConverter.GetBytes(state).CopyTo(b, 12); BitConverter.GetBytes(mask).CopyTo(b, 16);
    WriteProcessMemory(p, mem, b, (UIntPtr)88, out n);
    Send(list, 0x102B, (IntPtr)i, mem);
    VirtualFreeEx(p, mem, UIntPtr.Zero, 0x8000); CloseHandle(p);
  }
  [DllImport("user32.dll")] static extern int GetMenuItemCount(IntPtr m);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern int GetMenuString(IntPtr m, uint item, StringBuilder s, int n, uint flags);
  [DllImport("user32.dll")] static extern uint GetMenuState(IntPtr m, uint item, uint flags);
  // The entries of popup menu window `menu` (#32768) from its HMENU (MN_GETHMENU): "-" for a separator, else the
  // text without its key hint; "!" before a disabled one.
  public static string[] MenuEntries(IntPtr menu) {
    IntPtr m = Send(menu, 0x1E1, IntPtr.Zero, IntPtr.Zero);
    var r = new List<string>();
    for (int i = 0; i < GetMenuItemCount(m); i++) {
      uint st = GetMenuState(m, (uint)i, 0x400);
      var sb = new StringBuilder(256); GetMenuString(m, (uint)i, sb, 256, 0x400);
      bool sep = (st & 0x10) == 0 && (st & 0x800) != 0;
      r.Add(sep ? "-" : (((st & 0x3) != 0 ? "!" : "") + sb.ToString().Split('\t')[0].Replace("&", "")));
    }
    return r.ToArray();
  }
  // Focuses and selects the row named `name` alone (SELFLAG_TAKEFOCUS | SELFLAG_TAKESELECTION).
  public static bool Select(IntPtr list, string name) {
    var a = Acc(list); if (a == null) return false;
    for (int i = 1; i <= a.accChildCount; i++) { try { if (a.get_accName(i) == name) { a.accSelect(3, i); return true; } } catch { } }
    return false;
  }
}
'@
$Exe = (Resolve-Path $Exe).Path
$Work = Join-Path $env:TEMP "filebox sftp-test-$PID"
$Name = 'filebox-sftp-test'
$User = 'tester'
# A password made now, used once, never written anywhere but to chpasswd's stdin and the prompt's edit box.
$Secret = 'Sx-' + [Guid]::NewGuid().ToString('N').Substring(0, 20)
$rng = New-Object Random
$Port = $rng.Next(20000, 60000)
New-Item -ItemType Directory -Path (Join-Path $Work 'app dir'), (Join-Path $Work 'profile\filebox'), (Join-Path $Work 'local'), (Join-Path $Work 'temp') -Force | Out-Null
Set-Content -Path (Join-Path $Work 'profile\filebox\settings.ini') -Value "[general]`r`nlanguage=en`r`n"
$ExeCopy = Join-Path $Work 'app dir\filebox.exe'
Copy-Item $Exe $ExeCopy
$Docs = '/home/tester/docs'
$Url = "sftp://$User@127.0.0.1:$Port$Docs"
$results = New-Object System.Collections.Generic.List[string]
function Check($ok, $name, $detail) {
  $results.Add(('{0} {1}: {2}' -f $(if ($ok) { 'PASS' } else { 'FAIL' }), $name, $detail))
  # A failure with the app gone: what Windows and the crash handler kept (a crash relaunches with --recover and
  # leaves no event of its own), once.
  if (-not $ok -and $app -and $app.HasExited -and -not $script:told) {
    $script:told = $true
    $results.Add(('INFO the app had exited: code 0x{0:X8} at {1}' -f $app.ExitCode, $app.ExitTime))
    Get-ChildItem (Join-Path $Work 'local\filebox\crashes') -File -ErrorAction SilentlyContinue | ForEach-Object { $results.Add("INFO crash file $($_.Name) ($($_.Length) bytes)") }
    Get-CimInstance Win32_Process -Filter "Name='filebox.exe'" | Where-Object { $_.ExecutablePath -eq $ExeCopy } | ForEach-Object { $results.Add("INFO relaunched: pid $($_.ProcessId) $($_.CommandLine)"); Stop-Process -Id $_.ProcessId -ErrorAction SilentlyContinue }
    if (-not $Keep) { $script:Keep = Join-Path $(if ($saved['TEMP']) { $saved['TEMP'] } else { [IO.Path]::GetTempPath() }) "filebox-sftp-exit-$PID"; $results.Add("INFO log and crash files kept in $Keep") }
  }
}
function Wait-Until([scriptblock]$cond, $ms) {
  $sw = [Diagnostics.Stopwatch]::StartNew()
  while ($sw.ElapsedMilliseconds -lt $ms) { if (& $cond) { return $true }; Start-Sleep -Milliseconds 150 }
  [bool](& $cond)
}
function In-Box([string[]]$cmd) { (& docker --context $Context exec $Name @cmd 2>$null) -join "`n" }
function Start-Server {
  & docker --context $Context rm -f $Name *> $null
  & docker --context $Context run -d --name $Name -p "127.0.0.1:${Port}:22" filebox-sftp-test *> $null
  if ($LASTEXITCODE -ne 0) { throw "docker run failed (image built? docker --context $Context build -t filebox-sftp-test scripts\sftp-server)" }
  # Through stdin only: the password is on no command line.
  # PowerShell ends the piped line with CR LF: the CR is not part of the password.
  "${User}:$Secret" | & docker --context $Context exec -i $Name sh -c 'tr -d \\015 | chpasswd' *> $null
  $ok = Wait-Until { (In-Box @('sh', '-c', 'ls /etc/ssh/ssh_host_ed25519_key.pub')) -ne '' -and (Test-NetConnection 127.0.0.1 -Port $Port -InformationLevel Quiet -WarningAction SilentlyContinue) } 20000
  if (-not $ok) { throw 'the test server did not start' }
  (In-Box @('ssh-keygen', '-lf', '/etc/ssh/ssh_host_ed25519_key.pub')) -replace '^\d+ (SHA256:\S+).*$', '$1'
}
# The clipboard is the session's, shared with other programs: a busy moment is retried.
function Clip([scriptblock]$op) { for ($k = 0; $k -lt 20; $k++) { try { return (& $op) } catch { Start-Sleep -Milliseconds 250 } }; & $op }
# filebox's ssh.exe processes, each as "pid@start time": the same process, not only the same pid.
function Ssh-Of($appPid) { @(Get-CimInstance Win32_Process -Filter "Name='ssh.exe' AND ParentProcessId=$appPid" | ForEach-Object { "$($_.ProcessId)@$($_.CreationDate.ToString('o'))" }) }
# Which of `$ids` still run: the pid and its start time both match (a pid Windows gave a newer process does not count).
function Alive($ids) {
  @($ids | Where-Object { $_ } | Where-Object {
    $pid_, $at = $_ -split '@', 2
    $p = Get-CimInstance Win32_Process -Filter "ProcessId=$pid_" -ErrorAction SilentlyContinue
    $p -and $p.CreationDate.ToString('o') -eq $at
  })
}
function Launch {
  $script:told = $false
  $p = Start-Process -FilePath $ExeCopy -ArgumentList "`"$Url`"" -PassThru
  $null = $p.Handle
  $script:main = [IntPtr]::Zero
  $null = Wait-Until { $script:main = [S]::MainOf([uint32]$p.Id); $script:main -ne [IntPtr]::Zero } 10000
  $script:list = [S]::FindWindowEx($script:main, [IntPtr]::Zero, 'SysListView32', $null)
  $p
}
function Send-Command($cmd) { $null = [S]::PostMessage($script:main, 0x111, [IntPtr]$cmd, [IntPtr]::Zero) }
function Names { @([S]::Names($script:list) | Where-Object { $_ }) }
# The row named $name alone selected and focused (MSAA's accSelect focuses but does not select in an owner-data list).
function Pick($name) { $i = [array]::IndexOf(@([S]::Names($script:list)), $name); if ($i -lt 0) { return $false }; [S]::SetState($script:list, -1, 0, 3); [S]::SetState($script:list, $i, 3, 3); Start-Sleep -Milliseconds 200; $true }
# The list's own menu, opened from the keyboard: its entries; with -Pick, that entry is chosen with Down and Enter.
function Menu-Entries([string]$Pick) {
  $null = [S]::PostMessage($script:list, 0x7B, $script:list, [IntPtr](-1))
  $m = [IntPtr]::Zero
  $null = Wait-Until { $script:m = [S]::Top('#32768', [uint32]$app.Id, $true); $script:m -ne [IntPtr]::Zero } 5000
  $m = $script:m
  if ($m -eq [IntPtr]::Zero) { return @('no menu') }
  $e = @([S]::MenuEntries($m))
  $at = [array]::IndexOf(@($e | Where-Object { $_ -ne '-' }), $Pick)
  if ($Pick -and $at -ge 0) {
    for ($i = 0; $i -le $at; $i++) { $null = [S]::PostMessage($m, 0x100, [IntPtr]0x28, [IntPtr]::Zero) }
    $null = [S]::PostMessage($m, 0x100, [IntPtr]0x0D, [IntPtr]::Zero)
  } else { $null = [S]::PostMessage($m, 0x100, [IntPtr]0x1B, [IntPtr]::Zero) }
  $null = Wait-Until { [S]::Top('#32768', [uint32]$app.Id, $true) -eq [IntPtr]::Zero } 3000
  $e
}
# ssh.exe with key `$key` alone and filebox as its askpass program (as filebox starts it); the masked prompt is
# answered with `$answer`. The prompt's text, ssh's exit code and what it said.
function Key-Login($key, $answer) {
  $psi = New-Object Diagnostics.ProcessStartInfo $Ssh
  $kh = Join-Path $Work 'profile\filebox\known_hosts'
  $psi.Arguments = "-i `"$key`" -o IdentitiesOnly=yes -o PreferredAuthentications=publickey -o StrictHostKeyChecking=yes -o `"UserKnownHostsFile=\`"$kh\`"`" -o BatchMode=no -o NumberOfPasswordPrompts=1 -o ConnectTimeout=15 -s -l $User -p $Port -- 127.0.0.1 sftp"
  $psi.UseShellExecute = $false; $psi.RedirectStandardInput = $true; $psi.RedirectStandardError = $true; $psi.RedirectStandardOutput = $true; $psi.CreateNoWindow = $true
  foreach ($kv in @{ SSH_ASKPASS = $ExeCopy; SSH_ASKPASS_REQUIRE = 'force'; DISPLAY = 'filebox'; FILEBOX_ASKPASS = '1' }.GetEnumerator()) { $psi.EnvironmentVariables[$kv.Key] = $kv.Value }
  $p = [Diagnostics.Process]::Start($psi)
  $err = $p.StandardError.ReadToEndAsync()
  $h = [IntPtr]::Zero
  $null = Wait-Until { $script:h = [S]::Top('FileboxConnect', [uint32]$PID, $false); $script:h -ne [IntPtr]::Zero -or $p.HasExited } 30000
  $h = $script:h
  $prompt = ''
  if ($h -ne [IntPtr]::Zero) {
    $prompt = [S]::AllText($h)
    $null = [S]::SendText([S]::Child($h, 'Edit'), 0x0C, [IntPtr]::Zero, $answer)
    $null = [S]::Send($h, 0x111, [IntPtr]1, [IntPtr]::Zero) # IDOK
  }
  # Logged in, the SFTP subsystem waits for a request: no input ends it.
  $null = Wait-Until { $p.HasExited } 3000
  if (-not $p.HasExited) { $p.StandardInput.Close() }
  if (-not $p.WaitForExit(20000)) { $p.Kill() }
  @{ prompt = $prompt; code = $p.ExitCode; said = ($err.Result -replace '\s+', ' ').Trim() }
}
function Status { [S]::AllText($script:main) -replace '^.*\| ', '' }
function Answer-Prompts($appPid, $fingerprint) {
  # Up to 3 prompts from the askpass mode, answered by kind; a passphrase for a key of the user's own is cancelled.
  $seen = @()
  for ($k = 0; $k -lt 3; $k++) {
    $h = [IntPtr]::Zero
    $null = Wait-Until { $script:h = [S]::Top('#32770', [uint32]$appPid, $false); if ($script:h -eq [IntPtr]::Zero) { $script:h = [S]::Top('FileboxConnect', [uint32]$appPid, $false) }; $script:h -ne [IntPtr]::Zero -or (Names) -contains 'plain.txt' } 30000
    $h = $script:h
    if ($h -eq [IntPtr]::Zero) { break }
    $text = [S]::AllText($h)
    if ([S]::Cls($h) -eq '#32770') {
      $seen += "question (pid $([S]::Pid($h)) of $appPid; shows the fingerprint: $($text.Contains($fingerprint)))"
      $script:question = $text
      $null = [S]::Send($h, 0x111, [IntPtr]6, [IntPtr]::Zero) # IDYES
    } elseif ($text -match 'Passphrase') {
      $seen += 'passphrase (cancelled)'
      $null = [S]::Send($h, 0x111, [IntPtr]2, [IntPtr]::Zero)
    } else {
      $seen += 'password'
      $edit = [S]::Child($h, 'Edit')
      $null = [S]::SendText($edit, 0x0C, [IntPtr]::Zero, $Secret)
      $null = [S]::Send($h, 0x111, [IntPtr]1, [IntPtr]::Zero) # IDOK
    }
    $null = Wait-Until { -not [S]::Text($h) } 5000
    Start-Sleep -Milliseconds 300
  }
  $seen -join ', '
}
$saved = @{}
foreach ($n in 'APPDATA', 'LOCALAPPDATA', 'TEMP', 'TMP', 'SSH_AUTH_SOCK', 'FILEBOX_INSTALL_DIR', 'FILEBOX_REG_BASE') { $saved[$n] = [Environment]::GetEnvironmentVariable($n) }
$app = $null; $clip = $null
try {
  $fp = Start-Server
  $env:APPDATA = Join-Path $Work 'profile'; $env:LOCALAPPDATA = Join-Path $Work 'local'; $env:TEMP = Join-Path $Work 'temp'; $env:TMP = $env:TEMP
  $env:FILEBOX_INSTALL_DIR = Join-Path $Work 'install'; $env:FILEBOX_REG_BASE = "Software\filebox-test\sftp$PID"
  # Not the owner's agent: its keys would be offered first.
  $env:SSH_AUTH_SOCK = "\\.\pipe\filebox-sftp-test-no-agent-$PID"
  $app = Launch
  if ($script:main -eq [IntPtr]::Zero) { throw 'filebox showed no window' }
  $asked = Answer-Prompts $app.Id $fp
  Check ($script:question -and $script:question.Contains($fp) -and $asked -match 'password') 'first connection: the question shows the server''s fingerprint, then the password prompt' "$asked; server key $fp"
  $kh = Join-Path $Work 'profile\filebox\known_hosts'
  Check ((Test-Path $kh) -and (Get-Content $kh -Raw) -match "\[127\.0\.0\.1\]:$Port ssh-ed25519") 'Yes wrote the key to filebox''s own known_hosts' $(if (Test-Path $kh) { (Get-Content $kh -Raw).Substring(0, 40) } else { 'missing' })
  $snapshot = @{ rows = @() }
  $listed = Wait-Until { $snapshot.rows = @(Names); $snapshot.rows -contains 'plain.txt' -and $snapshot.rows.Count -ge 5 } 30000
  $n = $snapshot.rows
  $want = @('sub dir', 'big.bin', 'link-to-passwd', 'plain.txt', 'ñandú über.txt')
  Check ($listed -and (($n -join '|') -eq ($want -join '|'))) 'the folder lists, folders first, hostile names left out' ("rows: " + ($n -join ', ') + "; status: " + (Status))
  Check ((Status) -match '3 not shown') 'the status bar counts the names left out' (Status)
  Check (-not ([S]::Text($script:main)).Contains($Secret)) 'the title has no password' ([S]::Text($script:main))
  $sshPids = @(Ssh-Of $app.Id)

  # A subfolder opens, Up comes back.
  $sel = [S]::Select($script:list, 'sub dir'); Start-Sleep -Milliseconds 200; Send-Command 7
  Check ($sel -and (Wait-Until { (Names) -contains 'inner.txt' } 15000)) 'a subfolder opens with Enter' ((Names) -join ', ')
  Send-Command 3
  $null = Wait-Until { (Names) -contains 'plain.txt' } 15000

  # Copy out: the clipboard gets the fetched file; its hash is the server's.
  $clip = @{ files = @(Get-Clipboard -Format FileDropList -ErrorAction SilentlyContinue | Where-Object { $_ }); text = (Get-Clipboard -Raw -ErrorAction SilentlyContinue) }
  Clip { Set-Clipboard -Value 'filebox-sftp-check' -ErrorAction Stop }
  $null = Pick 'big.bin'
  Send-Command 43 # Copy
  $got = $null
  $null = Wait-Until { $script:got = @(Get-Clipboard -Format FileDropList -ErrorAction SilentlyContinue) | Where-Object { $_.Name -eq 'big.bin' } | Select-Object -First 1; $null -ne $script:got } 60000
  $server = (In-Box @('sha256sum', "$Docs/big.bin")) -replace '\s.*$', ''
  $local = if ($got) { (Get-FileHash -Algorithm SHA256 -LiteralPath $got.FullName).Hash.ToLower() } else { 'none' }
  Check ($got -and $local -eq $server) 'Copy fetches the file with the server''s SHA-256' "local $local, server $server; windows: $([S]::Windows([uint32]$app.Id))"
  $zone = if ($got) { Get-Content -LiteralPath $got.FullName -Stream Zone.Identifier -ErrorAction SilentlyContinue } else { $null }
  Check (($zone -join ' ') -match 'ZoneId=3') 'the copy carries Mark-of-the-Web' ($zone -join ' ')

  # A folder copied out: every file in it is marked too.
  Clip { Set-Clipboard -Value 'filebox-sftp-check' -ErrorAction Stop }
  $null = Pick 'sub dir'
  Send-Command 43 # Copy
  $dir = $null
  $null = Wait-Until { $script:dir = @(Get-Clipboard -Format FileDropList -ErrorAction SilentlyContinue) | Where-Object { $_.Name -eq 'sub dir' } | Select-Object -First 1; $null -ne $script:dir } 60000
  $inner = if ($dir) { Join-Path $dir.FullName 'inner.txt' } else { '' }
  $zone = if ($inner -and (Test-Path -LiteralPath $inner)) { Get-Content -LiteralPath $inner -Stream Zone.Identifier -ErrorAction SilentlyContinue } else { 'no inner.txt' }
  Check (($zone -join ' ') -match 'ZoneId=3') 'a folder''s copy marks each file with Mark-of-the-Web' "$inner : $($zone -join ' ')"

  # The listing's own menu, opened as Shift+F10 opens it (WM_CONTEXTMENU at -1): only what SFTP supports, every entry
  # named; Copy address picked from the keyboard puts the folder's address, without a password, on the clipboard.
  Clip { Set-Clipboard -LiteralPath $Exe -ErrorAction Stop }
  $null = Pick 'plain.txt'
  $row = Menu-Entries
  [S]::SetState($script:list, -1, 0, 3)
  $bg = Menu-Entries -Pick 'Copy address'
  $addr = ''
  $null = Wait-Until { $script:addr = Get-Clipboard -Raw -ErrorAction SilentlyContinue; "$script:addr".StartsWith('sftp://') } 5000
  $want = @('Open', 'Copy', 'Rename', 'Delete', '-', 'Copy address', 'Refresh')
  Check ((($row -join '|') -eq ($want -join '|')) -and (($bg -join '|') -eq 'Paste|New folder|-|Copy address|Refresh') -and "$addr".Trim() -eq $Url) 'the context menu offers what SFTP supports, by keyboard' "row: $($row -join ', '); background: $($bg -join ', '); copied: $addr"

  # Copy in: a local file pasted into the folder lands on the server whole.
  $up = Join-Path $Work 'up load.bin'
  $bytes = New-Object byte[] 1500000; $rng.NextBytes($bytes); [IO.File]::WriteAllBytes($up, $bytes)
  Clip { Set-Clipboard -LiteralPath $up -ErrorAction Stop }
  Send-Command 44 # Paste
  $pasted = Wait-Until { (Names) -contains 'up load.bin' } 60000
  $sum = (In-Box @('sha256sum', "$Docs/up load.bin")) -replace '\s.*$', ''
  Check ($pasted -and $sum -eq (Get-FileHash -Algorithm SHA256 $up).Hash.ToLower()) 'Paste uploads the file with the same SHA-256' "server $sum; leftover .part files: $((In-Box @('sh', '-c', "ls -a $Docs | grep -c part")))"

  # Paste over a file already there: Replace asks, Yes replaces it whole, and nothing is left beside it.
  $over = Join-Path $Work 'over\plain.txt'
  New-Item -ItemType Directory -Path (Split-Path $over) -Force | Out-Null
  Set-Content -LiteralPath $over -Value 'replaced by the check' -NoNewline
  Clip { Set-Clipboard -LiteralPath $over -ErrorAction Stop }
  Send-Command 44 # Paste
  $box = [IntPtr]::Zero
  $null = Wait-Until { $script:box = [S]::Top('#32770', [uint32]$app.Id, $true); $script:box -ne [IntPtr]::Zero -and [S]::AllText($script:box) -match 'Replace' } 10000
  $asked = if ($box -ne [IntPtr]::Zero) { [S]::AllText($box) } else { '' }
  if ($box -ne [IntPtr]::Zero) { $null = [S]::Send($box, 0x111, [IntPtr]6, [IntPtr]::Zero) } # IDYES
  $want = (Get-FileHash -Algorithm SHA256 $over).Hash.ToLower()
  $replaced = Wait-Until { ((In-Box @('sha256sum', "$Docs/plain.txt")) -replace '\s.*$', '') -eq $want } 20000
  $beside = In-Box @('sh', '-c', "ls -a $Docs | grep -E '^\.plain\.txt\.(part|old)-' | wc -l")
  Check ($asked -match 'Replace' -and $replaced -and "$beside".Trim() -eq '0') 'Paste over a file asks, then replaces it whole' "asked: $asked; leftovers beside it: $beside"

  # Rename in place.
  $null = Pick 'up load.bin'
  Send-Command 45 # Rename
  $edit = [IntPtr]::Zero
  $null = Wait-Until { $script:edit = [S]::Send($script:list, 0x1018, [IntPtr]::Zero, [IntPtr]::Zero); $script:edit -ne [IntPtr]::Zero } 5000 # LVM_GETEDITCONTROL
  if ($edit -ne [IntPtr]::Zero) { $null = [S]::SendText($edit, 0x0C, [IntPtr]::Zero, 'renamed.bin'); $null = [S]::PostMessage($edit, 0x100, [IntPtr]0x0D, [IntPtr]::Zero) }
  $renamed = Wait-Until { (Names) -contains 'renamed.bin' } 20000
  Check ($renamed -and (In-Box @('sh', '-c', "test -f $Docs/renamed.bin && echo yes")) -eq 'yes') 'Rename renames on the server' (((Names) -join ', ') + "; edit $edit; windows: $([S]::Windows([uint32]$app.Id))")

  # Delete, confirmed.
  $null = Pick 'renamed.bin'
  Send-Command 46 # Delete
  $box = [IntPtr]::Zero
  $null = Wait-Until { $script:box = [S]::Top('#32770', [uint32]$app.Id, $true); $script:box -ne [IntPtr]::Zero -and [S]::AllText($script:box) -match 'Recycle Bin' } 10000
  $said = if ($box -ne [IntPtr]::Zero) { [S]::AllText($box) } else { '' }
  if ($box -ne [IntPtr]::Zero) { $null = [S]::Send($box, 0x111, [IntPtr]6, [IntPtr]::Zero) }
  $gone = Wait-Until { -not ((Names) -contains 'renamed.bin') } 20000
  Check ($gone -and $said -match 'Recycle Bin' -and (In-Box @('sh', '-c', "test -e $Docs/renamed.bin || echo gone")) -eq 'gone') 'Delete asks, then removes it from the server' $said

  # New folder.
  Send-Command 53
  $made = Wait-Until { (Names) -contains 'New folder' } 20000
  Check ($made -and (In-Box @('sh', '-c', "test -d '$Docs/New folder' && echo yes")) -eq 'yes') 'New folder makes a folder on the server' ((Names) -join ', ')

  # View memory and history (an SFTP listing is not a folder of the shell): List view (65) on the SFTP folder, then
  # the profile's files a moment later. folders.txt gets no line for it (only shell folders are remembered); the
  # recent list, which the address bar's suggestions offer again, keeps its address without a password.
  Send-Command 65
  Start-Sleep -Seconds 4
  $folders = Join-Path $Work 'profile\filebox\folders.txt'
  $recent = Join-Path $Work 'profile\filebox\recent.txt'
  $fl = if (Test-Path $folders) { @(Get-Content -LiteralPath $folders) } else { @() }
  $rl = if (Test-Path $recent) { @(Get-Content -LiteralPath $recent) } else { @() }
  $sftpLines = @($fl | Where-Object { $_ -match 'sftp:' })
  Check ($sftpLines.Count -eq 0 -and ($rl -contains $Url) -and -not (($fl + $rl) -join "`n").Contains($Secret)) 'an SFTP folder''s view is not written to folders.txt; recent.txt keeps its address without a password' "folders.txt sftp lines: $($sftpLines -join ' / ') ($($fl.Count) lines); recent.txt: $($rl -join ' | ')"
  Send-Command 25 # Details again for the steps after
  Start-Sleep -Milliseconds 500

  # Dual pane (F9, 101): the second pane opens the same folder on the same session (no second login, no new ssh.exe).
  # A Paste in the second pane, with the focus moved back to the first before it ends, lists the file in the second
  # pane: an SFTP job's refresh goes to the tabs showing its folder, not to whichever pane has the focus. Shift+F5 and
  # Shift+F7 (103, 104) with an SFTP pane say why and copy nothing. Closing the second pane's tab (11) leaves the first
  # pane's session working: F5 lists again with no prompt and the same ssh.exe.
  $first = $script:list
  $sshBefore = @(Ssh-Of $app.Id)
  Send-Command 101
  $second = [IntPtr]::Zero
  $null = Wait-Until {
    $script:second = [S]::FindWindowEx($script:main, [IntPtr]::Zero, 'SysListView32', $null)
    if ($script:second -eq $first) { $script:second = [S]::FindWindowEx($script:main, $first, 'SysListView32', $null) }
    $script:second -ne [IntPtr]::Zero -and (@([S]::Names($script:second)) -contains 'plain.txt')
  } 20000
  $sshNow = @(Ssh-Of $app.Id)
  $both = ($second -ne [IntPtr]::Zero) -and (@([S]::Names($second)) -contains 'plain.txt') -and (@([S]::Names($first)) -contains 'plain.txt')
  Check ($both -and ($sshNow -join ',') -eq ($sshBefore -join ',')) 'dual pane: the second pane lists the SFTP folder on the same session' "second list $second rows: $(@([S]::Names($second)) -join ', '); ssh before $($sshBefore -join ', '), after $($sshNow -join ', ')"
  # The status bar's own text (with two lists, the window's last text is no longer the status bar's).
  $bar = [S]::FindWindowEx($script:main, [IntPtr]::Zero, 'FileboxStatus', [NullString]::Value)
  $null = Pick 'plain.txt'
  Send-Command 103
  $null = Wait-Until { [S]::Text($bar) -match 'SFTP' } 3000
  $said5 = [S]::Text($bar)
  Send-Command 4 # F5: the status bar back to its counts
  $null = Wait-Until { [S]::Text($bar) -notmatch 'SFTP' } 5000
  $null = Pick 'plain.txt'
  Send-Command 104
  $null = Wait-Until { [S]::Text($bar) -match 'SFTP' } 3000
  $said7 = [S]::Text($bar)
  $still = In-Box @('sh', '-c', "test -f $Docs/plain.txt && echo yes")
  Check ($said5 -match 'SFTP' -and $said7 -match 'SFTP' -and $still -eq 'yes') 'dual pane: Shift+F5 and Shift+F7 with SFTP panes are refused with a message' "Shift+F5: $said5; Shift+F7: $said7; plain.txt still there: $still"
  $up2 = Join-Path $Work 'dual up.bin'
  $bytes = New-Object byte[] 8000000; $rng.NextBytes($bytes); [IO.File]::WriteAllBytes($up2, $bytes)
  Clip { Set-Clipboard -LiteralPath $up2 -ErrorAction Stop }
  Send-Command 105 # the second pane
  Start-Sleep -Milliseconds 500
  Send-Command 44 # Paste, in the second pane
  Send-Command 105 # the focus back to the first at once
  $inSecond = Wait-Until { (@([S]::Names($second)) -contains 'dual up.bin') } 30000
  $sum = (In-Box @('sha256sum', "$Docs/dual up.bin")) -replace '\s.*$', ''
  Check ($inSecond -and $sum -eq (Get-FileHash -Algorithm SHA256 $up2).Hash.ToLower()) 'dual pane: a Paste in the second pane lists there after the focus moved back to the first' "second list: $(@([S]::Names($second)) -join ', '); first list: $(@([S]::Names($first)) -join ', '); server $sum"
  Send-Command 105 # the second pane
  Start-Sleep -Milliseconds 500
  Send-Command 11 # close its tab: one tab left, dual pane ends
  $null = Wait-Until { -not [S]::IsWindowVisible($second) } 5000
  Start-Sleep -Milliseconds 500
  $script:list = $first
  Send-Command 4 # F5 in the pane left
  Start-Sleep -Milliseconds 300
  $relisted = Wait-Until { (Names) -contains 'dual up.bin' } 15000
  $prompt = [S]::Top('FileboxConnect', [uint32]$app.Id, $false)
  $sshAfter = @(Ssh-Of $app.Id)
  Check ($relisted -and $prompt -eq [IntPtr]::Zero -and ($sshAfter -join ',') -eq ($sshBefore -join ',')) 'dual pane: closing the second pane''s tab leaves the first pane''s session working' "rows: $((Names) -join ', '); prompt: $prompt; ssh $($sshAfter -join ', ')"

  # A local folder and the SFTP folder side by side. A second start with --new-tab hands the local folder to this
  # window as a new tab (focused); F9 puts the SFTP tab in the other pane. Shift+F5 from either side is refused and
  # moves nothing; Ctrl+C in the SFTP pane and Ctrl+V in the local one copies the file down; the other way uploads, and
  # the SFTP pane lists it although the focus went back to the local pane at once.
  $localDir = Join-Path $Work 'side by side'
  New-Item -ItemType Directory -Path $localDir -Force | Out-Null
  [IO.File]::WriteAllText((Join-Path $localDir 'local.txt'), 'from the local pane')
  $null = Start-Process -FilePath $ExeCopy -ArgumentList "--new-tab `"$localDir`"" -PassThru
  $localUp = Wait-Until { (Names) -contains 'local.txt' } 15000
  Send-Command 101
  $mixed = Wait-Until { (@([S]::Names($second)) -contains 'plain.txt') -and [S]::IsWindowVisible($second) } 15000
  $null = Pick 'local.txt'
  Send-Command 103
  $null = Wait-Until { [S]::Text($bar) -match 'SFTP' } 3000
  $fromLocal = [S]::Text($bar)
  Send-Command 105 # the SFTP pane
  Start-Sleep -Milliseconds 500
  $script:list = $second
  $null = Pick 'plain.txt'
  Send-Command 103
  $null = Wait-Until { [S]::Text($bar) -match 'SFTP' } 3000
  $fromSftp = [S]::Text($bar)
  Start-Sleep -Milliseconds 500
  $moved = (In-Box @('sh', '-c', "test -e $Docs/local.txt && echo up")) + (Test-Path (Join-Path $localDir 'plain.txt'))
  Check ($localUp -and $mixed -and $fromLocal -match 'SFTP' -and $fromSftp -match 'SFTP' -and $moved -eq 'False') 'local and SFTP panes: Shift+F5 from either side is refused and copies nothing' "local tab=$localUp; dual=$mixed; from local: $fromLocal; from SFTP: $fromSftp; transferred: $moved"
  Clip { Set-Clipboard -Value 'filebox-sftp-check' -ErrorAction Stop }
  $null = Pick 'plain.txt'
  Send-Command 43 # Copy, in the SFTP pane
  $null = Wait-Until { @(Get-Clipboard -Format FileDropList -ErrorAction SilentlyContinue) | Where-Object { $_.Name -eq 'plain.txt' } } 30000
  Send-Command 105 # the local pane
  Start-Sleep -Milliseconds 500
  $script:list = $first
  Send-Command 44 # Paste, in the local pane
  $down = Join-Path $localDir 'plain.txt'
  $gotDown = Wait-Until { Test-Path -LiteralPath $down } 20000
  $server = (In-Box @('sha256sum', "$Docs/plain.txt")) -replace '\s.*$', ''
  $localSum = if ($gotDown) { (Get-FileHash -Algorithm SHA256 -LiteralPath $down).Hash.ToLower() } else { 'none' }
  Check ($gotDown -and $localSum -eq $server) 'local and SFTP panes: Ctrl+C in the SFTP pane, Ctrl+V in the local one copies the file down' "local $localSum, server $server"
  $null = Wait-Until { (Names) -contains 'local.txt' } 5000
  $null = Pick 'local.txt'
  Send-Command 43 # Copy, in the local pane
  $null = Wait-Until { @(Get-Clipboard -Format FileDropList -ErrorAction SilentlyContinue) | Where-Object { $_.Name -eq 'local.txt' } } 10000
  Send-Command 105 # the SFTP pane
  Start-Sleep -Milliseconds 500
  Send-Command 44 # Paste, in the SFTP pane
  Send-Command 105 # back to the local pane at once
  $upListed = Wait-Until { @([S]::Names($second)) -contains 'local.txt' } 30000
  $onServer = In-Box @('sh', '-c', "test -f $Docs/local.txt && echo yes")
  Check ($upListed -and $onServer -eq 'yes') 'local and SFTP panes: Ctrl+C in the local pane, Ctrl+V in the SFTP one uploads and the SFTP pane lists it' "SFTP list: $(@([S]::Names($second)) -join ', ')"

  # The tools of the round on an SFTP folder: Rename several (86), Duplicates (87), Disk usage (89), Copy SHA-256 (93)
  # and Tags and note (115) do nothing there (no dialog, no other view, the rows and title as they were).
  Send-Command 105 # the SFTP pane
  Start-Sleep -Milliseconds 500
  $script:list = $second
  [S]::SetState($second, -1, 3, 3) # every row selected
  $title = [S]::Text($script:main); $rows = (@([S]::Names($second)) -join ',')
  $opened = @()
  foreach ($cmd in 86, 87, 89, 93, 115) {
    Send-Command $cmd
    Start-Sleep -Milliseconds 700
    foreach ($cls in '#32770', 'FileboxRename', 'FileboxTags', 'FileboxConnect') { $w = [S]::Top($cls, [uint32]$app.Id, $true); if ($w -ne [IntPtr]::Zero) { $opened += "$cmd $cls"; $null = [S]::PostMessage($w, 0x10, [IntPtr]::Zero, [IntPtr]::Zero) } }
  }
  $usage = [S]::FindWindowEx($script:main, [IntPtr]::Zero, 'FileboxUsage', [NullString]::Value)
  $same = ([S]::Text($script:main) -eq $title) -and ((@([S]::Names($second)) -join ',') -eq $rows)
  Check ($same -and $opened.Count -eq 0 -and ($usage -eq [IntPtr]::Zero -or -not [S]::IsWindowVisible($usage))) 'Rename several, Duplicates, Disk usage, Copy SHA-256 and Tags do nothing on an SFTP folder' "title '$([S]::Text($script:main))' (was '$title'); rows same: $same; windows opened: $($opened -join ', '); usage shown: $($usage -ne [IntPtr]::Zero -and [S]::IsWindowVisible($usage))"
  [S]::SetState($second, -1, 0, 3)
  Send-Command 101 # dual pane off: the SFTP list stays
  Start-Sleep -Milliseconds 500

  # Two sessions: a second throwaway server on another port, in a tab of its own. Closing that tab ends its ssh.exe;
  # the first session goes on (F5 lists, no prompt, its ssh.exe still running).
  $Port2 = $Port + 1
  & docker --context $Context run -d --name "$Name-2" -p "127.0.0.1:${Port2}:22" filebox-sftp-test *> $null
  "${User}:$Secret" | & docker --context $Context exec -i "$Name-2" sh -c 'tr -d \\015 | chpasswd' *> $null
  $null = Wait-Until { (& docker --context $Context exec "$Name-2" sh -c 'ls /etc/ssh/ssh_host_ed25519_key.pub' 2>$null) -and (Test-NetConnection 127.0.0.1 -Port $Port2 -InformationLevel Quiet -WarningAction SilentlyContinue) } 20000
  $sshOne = @(Ssh-Of $app.Id)
  $null = Start-Process -FilePath $ExeCopy -ArgumentList "--new-tab `"sftp://${User}@127.0.0.1:$Port2$Docs`"" -PassThru
  # The prompts' wait also ends when the list shows plain.txt, which the 127.0.0.1 tab already does: no list meanwhile.
  $script:list = $bar
  $null = Answer-Prompts $app.Id $fp
  $script:list = [S]::FindWindowEx($script:main, [IntPtr]::Zero, 'SysListView32', $null); if (-not [S]::IsWindowVisible($script:list)) { $script:list = [S]::FindWindowEx($script:main, $script:list, 'SysListView32', $null) }
  $twoUp = Wait-Until { (@(Ssh-Of $app.Id)).Count -eq $sshOne.Count + 1 -and (Names) -contains 'plain.txt' } 30000
  $sshTwo = @(Ssh-Of $app.Id)
  $newSsh = @($sshTwo | Where-Object { $sshOne -notcontains $_ })
  Send-Command 11 # close the localhost tab
  $ended = @(); $null = Wait-Until { (Alive $newSsh).Count -eq 0 } 15000
  $script:list = [S]::FindWindowEx($script:main, [IntPtr]::Zero, 'SysListView32', $null); if (-not [S]::IsWindowVisible($script:list)) { $script:list = [S]::FindWindowEx($script:main, $script:list, 'SysListView32', $null) }
  Send-Command 4
  $again = Wait-Until { (Names) -contains 'plain.txt' } 15000
  $prompt = [S]::Top('FileboxConnect', [uint32]$app.Id, $false)
  Check ($twoUp -and $newSsh.Count -eq 1 -and (Alive $newSsh).Count -eq 0 -and (Alive $sshOne).Count -eq $sshOne.Count -and $again -and $prompt -eq [IntPtr]::Zero) 'two sessions (two servers): closing one tab ends its ssh.exe only; the other lists on with no prompt' "first $($sshOne -join ', '); second $($newSsh -join ', '), still running: $((Alive $newSsh) -join ', '); first still running: $((Alive $sshOne) -join ', '); listed again: $again"
  $script:list = $first

  # Killed as a crash would: its ssh.exe goes with it (job object).
  $sshPids = @(@($sshPids) + @(Ssh-Of $app.Id) | Select-Object -Unique)
  $app.Kill(); $exited = $app.WaitForExit(5000); $script:told = $true
  $left = @(); $null = Wait-Until { $script:left = Alive $sshPids; $script:left.Count -eq 0 } 5000
  Check ($exited -and $sshPids.Count -gt 0 -and $left.Count -eq 0) 'killing filebox ends its ssh.exe' "filebox exited: $exited; ssh (pid@start) $($sshPids -join ', '); still running: $($left -join ', ')"

  # A key with a passphrase, made now. ssh reads keys only from the real ~\.ssh (it ignores USERPROFILE and HOME),
  # which a test must not touch: so ssh.exe runs here with -i and filebox as its askpass program, as filebox
  # starts it. The prompt says passphrase; a wrong one is refused; the right one logs in; it is written nowhere.
  $Phrase = 'Kp-' + [Guid]::NewGuid().ToString('N').Substring(0, 20)
  $key = Join-Path $Work 'id_test'
  & (Join-Path (Split-Path $Ssh) 'ssh-keygen.exe') -q -t ed25519 -N $Phrase -C filebox-test -f $key *> $null
  Get-Content "$key.pub" | & docker --context $Context exec -i $Name sh -c 'tr -d \\015 > /tmp/k && install -d -o tester -m 700 /home/tester/.ssh && install -o tester -m 600 /tmp/k /home/tester/.ssh/authorized_keys' *> $null
  $wrong = Key-Login $key 'Kp-not-it'
  $right = Key-Login $key $Phrase
  Check ($wrong.prompt -match 'Passphrase' -and $wrong.prompt -notmatch 'Password' -and $wrong.prompt.Contains('id_test') -and $wrong.code -ne 0 -and $right.code -eq 0) 'a key''s passphrase is asked as one; a wrong one is refused, the right one logs in' "prompt: $($wrong.prompt); wrong: exit $($wrong.code), says $($wrong.said); right: exit $($right.code)"
  $files = @(Get-ChildItem -Path (Join-Path $Work 'profile'), (Join-Path $Work 'local'), (Join-Path $Work 'temp') -Recurse -File -Force -ErrorAction SilentlyContinue)
  $hits = @($files | Where-Object { $b = [IO.File]::ReadAllBytes($_.FullName); ([Text.Encoding]::UTF8.GetString($b) + [Text.Encoding]::Unicode.GetString($b)).Contains($Phrase) })
  Check ($hits.Count -eq 0 -and -not "$($wrong.said)$($right.said)".Contains($Phrase)) 'no file of the scratch profile or temp folder, and no ssh message, holds the passphrase' ("$($files.Count) files; hits: " + (($hits | ForEach-Object { $_.Name }) -join ', '))

  # The server's key changes (a new container makes a new host key): refused, with no question to accept it.
  $fp2 = Start-Server
  $app = Launch
  $box = [IntPtr]::Zero; $prompt = [IntPtr]::Zero
  $null = Wait-Until { $script:box = [S]::Top('#32770', [uint32]$app.Id, $true); $script:prompt = [S]::Top('#32770', [uint32]$app.Id, $false); if ($script:prompt -eq [IntPtr]::Zero) { $script:prompt = [S]::Top('FileboxConnect', [uint32]$app.Id, $false) }; $script:box -ne [IntPtr]::Zero -or $script:prompt -ne [IntPtr]::Zero } 30000
  $said = if ($box -ne [IntPtr]::Zero) { [S]::AllText($box) } else { '' }
  Check ($fp2 -ne $fp -and $box -ne [IntPtr]::Zero -and $prompt -eq [IntPtr]::Zero -and $said -match 'identity key has changed' -and $said -match 'known_hosts') 'a changed server key is refused, no question asked' "new key $fp2; $said"
  if ($box -ne [IntPtr]::Zero) { $null = [S]::PostMessage($box, 0x10, [IntPtr]::Zero, [IntPtr]::Zero) }
  if ($prompt -ne [IntPtr]::Zero) { $null = [S]::PostMessage($prompt, 0x10, [IntPtr]::Zero, [IntPtr]::Zero) }
  Start-Sleep -Milliseconds 500
  $sshPids = @(Ssh-Of $app.Id)
  $null = [S]::PostMessage($script:main, 0x10, [IntPtr]::Zero, [IntPtr]::Zero)
  $exited = $app.WaitForExit(10000)
  Check ($exited -and (Alive $sshPids).Count -eq 0) 'after a normal close no ssh.exe is left' "filebox exited: $exited; ssh (pid@start) $($sshPids -join ', ')"

  # Closed mid-upload while the server is frozen (it stops reading, ssh's window and pipe fill, the write blocks):
  # filebox and its ssh.exe still end within seconds. The new key is trusted first (the scratch known_hosts goes).
  # Only a key of another type is known for the server (an ECDSA key it never had; it has one ed25519 key), as a man in
  # the middle who offers a different type would make it. Windows' ssh 9.5 treats that as a changed key: refused with
  # no question, and nothing is trusted. (An ssh that asks instead says "keys of different type are already known",
  # which filebox shows as a warning of an attack: unit-tested in sftp_tests.rs.)
  $other = Join-Path $Work 'other_key'
  $kg = New-Object Diagnostics.ProcessStartInfo (Join-Path (Split-Path $Ssh) 'ssh-keygen.exe')
  $kg.Arguments = "-q -t ecdsa -N `"`" -f `"$other`""; $kg.UseShellExecute = $false; $kg.CreateNoWindow = $true
  $null = [Diagnostics.Process]::Start($kg).WaitForExit(20000)
  $pub = "$(Get-Content -LiteralPath "$other.pub" -Raw)".Trim() -split ' '
  Set-Content -LiteralPath $kh -Value "[127.0.0.1]:$Port $($pub[0]) $($pub[1])" -Encoding ascii
  $app = Launch
  $box = [IntPtr]::Zero; $q = [IntPtr]::Zero
  $null = Wait-Until { $script:box = [S]::Top('#32770', [uint32]$app.Id, $true); $script:q = [S]::Top('#32770', [uint32]$app.Id, $false); $script:box -ne [IntPtr]::Zero -or $script:q -ne [IntPtr]::Zero } 30000
  $said = if ($box -ne [IntPtr]::Zero) { [S]::AllText($box) } else { '' }
  $asked = if ($q -ne [IntPtr]::Zero) { [S]::AllText($q) } else { '' }
  if ($q -ne [IntPtr]::Zero) { $null = [S]::Send($q, 0x111, [IntPtr]7, [IntPtr]::Zero) } # IDNO
  $kept = "$(Get-Content -LiteralPath $kh -Raw)"
  Check ($q -eq [IntPtr]::Zero -and $said -match 'identity key has changed' -and $kept -notmatch 'ssh-ed25519') 'only a key of another type known: refused as a changed key, no question, nothing trusted' "error: $said; question: $asked; known_hosts: $kept"
  if ($box -ne [IntPtr]::Zero) { $null = [S]::PostMessage($box, 0x10, [IntPtr]::Zero, [IntPtr]::Zero) }
  $null = [S]::PostMessage($script:main, 0x10, [IntPtr]::Zero, [IntPtr]::Zero)
  if (-not $app.WaitForExit(10000)) { $app.Kill() }

  Remove-Item -LiteralPath $kh -ErrorAction SilentlyContinue
  $app = Launch
  $null = Answer-Prompts $app.Id $fp2
  $null = Wait-Until { (Names) -contains 'plain.txt' } 30000
  $huge = Join-Path $Work 'huge.bin'
  $f = [IO.File]::Create($huge); $f.SetLength(1GB); $f.Close()
  Clip { Set-Clipboard -LiteralPath $huge -ErrorAction Stop }
  Send-Command 44 # Paste
  $null = Wait-Until { (In-Box @('sh', '-c', "ls -a $Docs | grep -c '^\.huge\.bin\.part-'")) -eq '1' } 20000
  $sshPids = @(Ssh-Of $app.Id)
  & docker --context $Context pause $Name *> $null
  # A second job, a Copy, waits behind the frozen upload: when the close ends the session it fails, and that error
  # must not hold filebox open behind a message box with no window.
  $null = Pick 'big.bin'
  Send-Command 43 # Copy
  Start-Sleep -Seconds 2
  $sw = [Diagnostics.Stopwatch]::StartNew()
  $null = [S]::PostMessage($script:main, 0x10, [IntPtr]::Zero, [IntPtr]::Zero)
  $exited = $app.WaitForExit(30000)
  $took = $sw.Elapsed.TotalSeconds
  $left = @(); $null = Wait-Until { $script:left = Alive $sshPids; $script:left.Count -eq 0 } 5000
  & docker --context $Context unpause $Name *> $null
  Check ($exited -and $took -lt 15 -and $sshPids.Count -gt 0 -and $left.Count -eq 0) 'closed while the frozen server blocks an upload and a Copy waits, filebox and its ssh.exe end within seconds' ("filebox exited: $exited after {0:N1} s; ssh (pid@start) $($sshPids -join ', '); still running: $($left -join ', ')" -f $took)

  $files = @(Get-ChildItem -Path (Join-Path $Work 'profile'), (Join-Path $Work 'local'), (Join-Path $Work 'temp') -Recurse -File -Force -ErrorAction SilentlyContinue)
  $hits = @($files | Where-Object { $b = [IO.File]::ReadAllBytes($_.FullName); ([Text.Encoding]::UTF8.GetString($b) + [Text.Encoding]::Unicode.GetString($b)).Contains($Secret) })
  Check ($hits.Count -eq 0) 'no file of the scratch profile holds the password' ("$($files.Count) files; hits: " + (($hits | ForEach-Object { $_.Name }) -join ', '))
  $log = Join-Path $Work 'local\filebox\filebox.log'
  $logged = @(Get-ChildItem -Path $Work -Recurse -Filter 'filebox.log' -ErrorAction SilentlyContinue | ForEach-Object { Get-Content $_.FullName })
  $results.Add('INFO log: ' + (($logged | Where-Object { $_ -match 'sftp' }) -join ' / '))
} catch {
  Check $false 'the check ran' $_.Exception.Message
} finally {
  foreach ($k in $saved.Keys) { [Environment]::SetEnvironmentVariable($k, $saved[$k]) }
  if ($app -and -not $app.HasExited) { $app.Kill() }
  if ($clip) { if ($clip.files.Count) { Clip { Set-Clipboard -LiteralPath ($clip.files | ForEach-Object { $_.FullName }) -ErrorAction Stop } } elseif ($clip.text) { Clip { Set-Clipboard -Value $clip.text -ErrorAction Stop } } }
  & docker --context $Context rm -f $Name *> $null
  & docker --context $Context rm -f "$Name-2" *> $null
  $results | ForEach-Object { $_ }
  Start-Sleep -Milliseconds 300
  # -Keep: the profile's log and crash files, for a failure (they never hold the password: checked above).
  if ($Keep) { Copy-Item -Path (Join-Path $Work 'local\filebox') -Destination $Keep -Recurse -Force -ErrorAction SilentlyContinue }
  Remove-Item -LiteralPath $Work -Recurse -Force -ErrorAction SilentlyContinue
  Remove-Item "HKCU:\Software\filebox-test\sftp$PID" -Recurse -Force -ErrorAction SilentlyContinue
}
if ($results -match '^FAIL') { exit 1 }
exit 0
