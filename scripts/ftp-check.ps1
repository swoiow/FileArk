# Live FTP check (#36): a copy of the exe on a scratch profile against scripts\ftp-server.py, a read-only server on
# 127.0.0.1. It drives the window with messages and MSAA only: no real keyboard or mouse input, no clipboard.
# Checks: the root lists, a subfolder opens with Enter, Up returns, a refused login says so, the shell's copy engine
# copies a file out, and the password is never in the title, the address box, a message, the search box's
# suggestions or any file of the profile. The preview pane shows FTP files from copies nothing else can write, in a
# folder only this user may open; F5 copies again, and a copy given up while the server is slow is never kept.
# Needs Python 3 (-Python, default `python` on PATH). Exits 1 on any FAIL.
param([string]$Exe = (Join-Path $PSScriptRoot '..\target\release\filebox.exe'), [int]$Port = 52121, [string]$Python = 'python')
$ErrorActionPreference = 'Stop'
Add-Type -ReferencedAssemblies Accessibility, System.Drawing @'
using System; using System.Collections.Generic; using System.Runtime.InteropServices; using System.Text; using Accessibility;
public static class F {
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern IntPtr FindWindowEx(IntPtr p, IntPtr a, string c, string t);
  [DllImport("user32.dll")] public static extern IntPtr GetDlgItem(IntPtr h, int id);
  [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr h, uint m, IntPtr w, IntPtr l);
  [DllImport("user32.dll", CharSet=CharSet.Unicode, EntryPoint="SendMessageW")] public static extern IntPtr SendText(IntPtr h, uint m, IntPtr w, string l);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern int GetWindowText(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll", CharSet=CharSet.Unicode, EntryPoint="SendMessageW")] static extern IntPtr GetText(IntPtr h, uint m, IntPtr n, StringBuilder s);
  // WM_GETTEXT: an edit box of another process answers this, not GetWindowText.
  public static string EditText(IntPtr h) { var s = new StringBuilder(4096); GetText(h, 0x0D, (IntPtr)4096, s); return s.ToString(); }
  [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  delegate bool Cb(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] static extern bool EnumWindows(Cb cb, IntPtr l);
  [DllImport("user32.dll")] static extern bool EnumChildWindows(IntPtr p, Cb cb, IntPtr l);
  [DllImport("oleacc.dll")] static extern int AccessibleObjectFromWindow(IntPtr h, uint id, ref Guid iid, [MarshalAs(UnmanagedType.Interface)] out object o);
  public static string Text(IntPtr h) { var s = new StringBuilder(4096); GetWindowText(h, s, 4096); return s.ToString(); }
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern int GetClassName(IntPtr h, StringBuilder s, int n);
  public static string Class(IntPtr h) { var s = new StringBuilder(256); GetClassName(h, s, 256); return s.ToString(); }
  // The process's main window, by its class: on a hidden desktop Process.MainWindowHandle can name another window.
  public static IntPtr MainOf(uint pid) {
    IntPtr found = IntPtr.Zero;
    EnumWindows((h, l) => { uint p; GetWindowThreadProcessId(h, out p); if (p == pid && Class(h) == "FileboxMain") { found = h; return false; } return true; }, IntPtr.Zero);
    return found;
  }
  // A visible dialog of the process: a message box or a login dialog (not the input indicator Windows gives it).
  public static IntPtr Popup(uint pid, IntPtr main) {
    IntPtr found = IntPtr.Zero;
    EnumWindows((h, l) => { uint p; GetWindowThreadProcessId(h, out p); if (p == pid && h != main && IsWindowVisible(h) && Class(h) == "#32770") { found = h; return false; } return true; }, IntPtr.Zero);
    return found;
  }
  // The window's own text and every child's.
  public static string AllText(IntPtr h) {
    var sb = new StringBuilder(Text(h));
    EnumChildWindows(h, (c, l) => { sb.Append(" | ").Append(Text(c)); return true; }, IntPtr.Zero);
    return sb.ToString();
  }
  static IAccessible Acc(IntPtr h) { Guid g = new Guid("618736E0-3C3D-11CF-810C-00AA00389B71"); object o; return AccessibleObjectFromWindow(h, 0xFFFFFFFC, ref g, out o) == 0 ? o as IAccessible : null; }
  public static string[] Names(IntPtr list) {
    var a = Acc(list); var r = new List<string>(); if (a == null) return r.ToArray();
    for (int i = 1; i <= a.accChildCount; i++) { try { r.Add(a.get_accName(i) ?? ""); } catch { r.Add(""); } }
    return r.ToArray();
  }
  public struct RECT { public int l, t, r, b; }
  [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] static extern bool PrintWindow(IntPtr h, IntPtr dc, uint f);
  // Pure red pixels (every other one) in child `h`, cut from a PrintWindow render of its top-level window `top`.
  public static int Red(IntPtr top, IntPtr h) {
    RECT a, b; GetWindowRect(top, out a); GetWindowRect(h, out b);
    if (a.r <= a.l || a.b <= a.t) return -1;
    using (var bmp = new System.Drawing.Bitmap(a.r - a.l, a.b - a.t)) {
      using (var g = System.Drawing.Graphics.FromImage(bmp)) { var dc = g.GetHdc(); PrintWindow(top, dc, 2); g.ReleaseHdc(dc); }
      int n = 0;
      for (int y = Math.Max(0, b.t - a.t); y < Math.Min(bmp.Height, b.b - a.t); y += 2)
        for (int x = Math.Max(0, b.l - a.l); x < Math.Min(bmp.Width, b.r - a.l); x += 2) { var c = bmp.GetPixel(x, y); if (c.R > 200 && c.G < 60 && c.B < 60) n++; }
      return n;
    }
  }
  // The user's browsing history, which the shell's FTP folder adds each place it opens to (and the address bar offers
  // again): the check takes back what its own run added. Only the methods called have their real parameters.
  [StructLayout(LayoutKind.Sequential)] struct STATURL { public int cbSize; public IntPtr pwcsUrl; public IntPtr pwcsTitle; public long ftLastVisited, ftLastUpdated, ftExpires; public int dwFlags; }
  [ComImport, Guid("3C374A42-BAE4-11CF-BF7D-00AA006946EE"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
  interface IEnumSTATURL { [PreserveSig] int Next(int celt, ref STATURL rgelt, out int fetched); }
  [ComImport, Guid("3C374A41-BAE4-11CF-BF7D-00AA006946EE"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
  interface IUrlHistoryStg { void AddUrl(); void DeleteUrl([MarshalAs(UnmanagedType.LPWStr)] string url, int flags); void QueryUrl(); void BindToObject(); IEnumSTATURL EnumUrls(); }
  static IUrlHistoryStg History() { return (IUrlHistoryStg)Activator.CreateInstance(Type.GetTypeFromCLSID(new Guid("3C374A40-BAE4-11CF-BF7D-00AA006946EE"))); }
  public static string[] HistoryUrls() {
    var r = new List<string>(); var e = History().EnumUrls(); var s = new STATURL(); s.cbSize = Marshal.SizeOf(s); int got;
    while (e.Next(1, ref s, out got) == 0 && got == 1) { r.Add(Marshal.PtrToStringUni(s.pwcsUrl) ?? ""); Marshal.FreeCoTaskMem(s.pwcsUrl); Marshal.FreeCoTaskMem(s.pwcsTitle); }
    return r.ToArray();
  }
  public static void ForgetUrl(string url) { History().DeleteUrl(url, 0); }
  // Focuses and selects the row named `name` (SELFLAG_TAKEFOCUS | SELFLAG_TAKESELECTION).
  public static bool Select(IntPtr list, string name) {
    var a = Acc(list); if (a == null) return false;
    for (int i = 1; i <= a.accChildCount; i++) { try { if (a.get_accName(i) == name) { a.accSelect(3, i); return true; } } catch { } }
    return false;
  }
}
'@
$Exe = (Resolve-Path $Exe).Path
$Secret = 'pa55-SECRET-w0rd'
$Wrong = 'wr0ng-SECRET-pa55'
$User = 'tester'
$Work = Join-Path $env:TEMP "filebox-ftp-test-$PID"
$Root = Join-Path $Work 'root'
New-Item -ItemType Directory -Path (Join-Path $Root 'docs'), (Join-Path $Work 'profile\filebox'), (Join-Path $Work 'local'), (Join-Path $Work 'out') -Force | Out-Null
Set-Content -Path (Join-Path $Root 'hello.txt') -Value ('hello from the ftp root ' * 40) -NoNewline
Set-Content -Path (Join-Path $Root 'docs\inner.txt') -Value 'inner' -NoNewline
Set-Content -Path (Join-Path $Root 'docs\second.txt') -Value 'second' -NoNewline
# A picture for the preview pane: 64 by 64, all red.
Add-Type -AssemblyName System.Drawing
$red = New-Object System.Drawing.Bitmap 64, 64
for ($y = 0; $y -lt 64; $y++) { for ($x = 0; $x -lt 64; $x++) { $red.SetPixel($x, $y, [System.Drawing.Color]::Red) } }
$red.Save((Join-Path $Root 'red.png'), [System.Drawing.Imaging.ImageFormat]::Png); $red.Dispose()
# The server sends a slow- file 6 s late (ftp-server.py).
Copy-Item (Join-Path $Root 'red.png') (Join-Path $Root 'slow-red.png')
Set-Content -Path (Join-Path $Work 'profile\filebox\settings.ini') -Value "[general]`r`nlanguage=en`r`n"
# A past search kept by a version that kept addresses with their password: never offered, and dropped from the file.
[IO.File]::WriteAllText((Join-Path $Work 'profile\filebox\searches.txt'), "plain search`nftp://${User}:$Secret@127.0.0.1:$Port/docs/")
$ExeCopy = Join-Path $Work 'filebox.exe'
Copy-Item $Exe $ExeCopy
$ServerLog = Join-Path $Work 'server.log'
$results = New-Object System.Collections.Generic.List[string]
# Printed at once, so a run that stops partway still shows how far it got.
function Check($ok, $name, $detail) { $line = '{0} {1}: {2}' -f $(if ($ok) { 'PASS' } else { 'FAIL' }), $name, $detail; $results.Add($line); Write-Host $line }
function Wait-Until([scriptblock]$cond, $ms) {
  $sw = [Diagnostics.Stopwatch]::StartNew()
  while ($sw.ElapsedMilliseconds -lt $ms) { if (& $cond) { return $true }; Start-Sleep -Milliseconds 100 }
  [bool](& $cond)
}
$saved = @{}
foreach ($n in 'APPDATA', 'LOCALAPPDATA', 'FILEBOX_INSTALL_DIR', 'FILEBOX_REG_BASE') { $saved[$n] = [Environment]::GetEnvironmentVariable($n) }
$server = $null; $app = $null
# This run's own server in the history: ftp://[user@]127.0.0.1:<port>/..., minus what was there before it started.
$OwnUrl = "^ftp://([^/@]*@)?127\.0\.0\.1:$Port/"
$HistoryBefore = @([F]::HistoryUrls() | Where-Object { $_ -match $OwnUrl })
try {
  $server = Start-Process -FilePath $Python -ArgumentList @('-I', "`"$PSScriptRoot\ftp-server.py`"", "`"$Root`"", $Port, $User, $Secret, "`"$ServerLog`"") -PassThru -WindowStyle Hidden
  if (-not (Wait-Until { Test-Path $ServerLog } 8000)) { throw "the FTP server did not start ($Python)" }
  # A scratch profile, and scratch install and registry bases in case a launch ever reaches them.
  $env:APPDATA = Join-Path $Work 'profile'; $env:LOCALAPPDATA = Join-Path $Work 'local'
  $env:FILEBOX_INSTALL_DIR = Join-Path $Work 'install'; $env:FILEBOX_REG_BASE = "Software\filebox-test\ftp$PID"
  $app = Start-Process -FilePath $ExeCopy -ArgumentList '"C:\Windows\Web"' -PassThru
  $null = $app.Handle
  $main = [IntPtr]::Zero
  $null = Wait-Until { $script:main = [F]::MainOf([uint32]$app.Id); $script:main -ne [IntPtr]::Zero } 8000
  if ($main -eq [IntPtr]::Zero) { throw 'filebox showed no window' }
  Start-Sleep -Milliseconds 1200
  $list = [F]::FindWindowEx($main, [IntPtr]::Zero, 'SysListView32', $null)
  $addr = [F]::GetDlgItem($main, 100)
  function Send-Command($cmd) { $null = [F]::PostMessage($main, 0x111, [IntPtr]$cmd, [IntPtr]::Zero) }
  # Ctrl+L, the text into the address box, Enter: as the commands they send.
  function Go($path) {
    Send-Command 5; Start-Sleep -Milliseconds 300
    $null = [F]::SendText($addr, 0x0C, [IntPtr]::Zero, $path)
    Send-Command 7
  }
  function Get-Names { @([F]::Names($list)) }
  function Shown { 'title=[{0}]' -f [F]::Text($main) }

  $url = "ftp://${User}:$Secret@127.0.0.1:$Port/"
  Go $url
  $listed = Wait-Until { (Get-Names) -contains 'hello.txt' } 60000
  Check ($listed -and ((Get-Names) -contains 'docs')) 'the root lists' ('items: ' + ((Get-Names) -join ', ') + '; ' + (Shown))
  Check (-not (Shown).Contains($Secret)) 'root: the title has no password' (Shown)
  Send-Command 5; Start-Sleep -Milliseconds 400
  $typed = [F]::EditText($addr)
  Check ($typed -like 'ftp://*127.0.0.1*' -and -not $typed.Contains($Secret)) 'the address box shows the place without the password' $typed
  $null = [F]::PostMessage($addr, 0x100, [IntPtr]0x1B, [IntPtr]::Zero); Start-Sleep -Milliseconds 300

  # The preview pane (CMD_TOGGLE_PREVIEW) shows an FTP file as it shows a local one: a text file's text, a picture.
  Send-Command 24
  $pane = [IntPtr]::Zero
  $null = Wait-Until { $script:pane = [F]::FindWindowEx($main, [IntPtr]::Zero, 'FileboxPreview', $null); $script:pane -ne [IntPtr]::Zero } 3000
  $edit = [F]::FindWindowEx($pane, [IntPtr]::Zero, 'Edit', $null)
  # Home, Down: hello.txt selected (MSAA's accSelect focuses a row of this list without selecting it).
  foreach ($k in 0x24, 0x28) { $null = [F]::PostMessage($list, 0x100, [IntPtr]$k, [IntPtr]::Zero) }
  $picked = (Get-Names)[1] -eq 'hello.txt'
  $text = ''
  $null = Wait-Until { $script:text = [F]::EditText($edit); $script:text -like 'hello from the ftp root*' } 15000
  Check ($picked -and $text -like 'hello from the ftp root*') 'the preview pane shows an FTP text file' ('{0} chars: {1}...; {2}' -f $text.Length, $text.Substring(0, [Math]::Min(30, $text.Length)), (Shown))
  $null = [F]::PostMessage($list, 0x100, [IntPtr]0x28, [IntPtr]::Zero)  # Down: red.png
  $picked = (Get-Names)[2] -eq 'red.png'
  $reds = 0
  $null = Wait-Until { $script:reds = [F]::Red($main, $pane); $script:reds -gt 200 } 15000
  Check ($picked -and $reds -gt 200) 'the preview pane shows an FTP picture' "$reds red pixels sampled in the pane"
  Check (-not ([F]::AllText($pane)).Contains($Secret) -and -not (Shown).Contains($Secret)) 'the pane and the title have no password' (Shown)

  # The copy the pane shows: another program, this user's own included, cannot write it over; its folder is this
  # user's alone (a protected list: the user and SYSTEM).
  # The app's copies: in its own folder, or (up to 1.2.1) under filebox-show-<pid>. The folders first: -Recurse on a
  # wildcard path would walk all of TEMP.
  function Get-Copies($filter) { @(Get-ChildItem $env:TEMP -Directory | Where-Object { $_.Name -like "filebox-ftp-$($app.Id)-*" -or $_.Name -eq "filebox-show-$($app.Id)" } | Get-ChildItem -Recurse -File -Filter $filter -ErrorAction SilentlyContinue) }
  function Get-Retrs($name) { @(Get-Content $ServerLog | Where-Object { $_ -match " RETR .*$([regex]::Escape($name))$" }).Count }
  $copy = Get-Copies '*.txt' | Select-Object -First 1
  $wrote = $false
  if ($copy) { try { [IO.File]::WriteAllText($copy.FullName, 'REPLACED by another program'); $wrote = $true } catch {} }
  $null = [F]::PostMessage($list, 0x100, [IntPtr]0x26, [IntPtr]::Zero)  # Up: hello.txt again, read from its copy
  Start-Sleep -Milliseconds 1500
  $text = [F]::EditText($edit)
  Check ($copy -and -not $wrote -and $text -like 'hello from the ftp root*') 'the copy the pane shows cannot be written over' ("copy '{0}'; written over: {1}; the pane: {2}..." -f $(if ($copy) { $copy.FullName }), $wrote, $text.Substring(0, [Math]::Min(30, $text.Length)))
  if ($copy) {
    $acl = Get-Acl -LiteralPath $copy.DirectoryName
    $sids = @($acl.Access | ForEach-Object { $_.IdentityReference.Translate([Security.Principal.SecurityIdentifier]).Value } | Sort-Object -Unique)
    $want = @([Security.Principal.WindowsIdentity]::GetCurrent().User.Value, 'S-1-5-18') | Sort-Object
    Check ($acl.AreAccessRulesProtected -and ($sids -join ',') -eq ($want -join ',')) "the copies' folder is this user's alone" "protected=$($acl.AreAccessRulesProtected); entries: $($sids -join ', ')"
  }

  # A copy given up while the server is slow (the pane closed meanwhile) is never kept, and opening the pane again
  # copies the file again.
  $pngs = (Get-Copies '*.png').Count
  foreach ($k in 0x24, 0x28, 0x28, 0x28) { $null = [F]::PostMessage($list, 0x100, [IntPtr]$k, [IntPtr]::Zero) }  # slow-red.png
  $picked = (Get-Names)[3] -eq 'slow-red.png'
  $null = Wait-Until { (Get-Retrs 'slow-red.png') -ge 1 } 5000
  Send-Command 24; Start-Sleep -Milliseconds 300  # the preview pane closes while the server waits
  Start-Sleep -Milliseconds 9000
  $kept = (Get-Copies '*.png').Count
  Check ($picked -and $kept -eq $pngs) 'a copy given up while the server is slow is not kept' "png copies before closing the pane: $pngs, 9 s later: $kept"
  Send-Command 24
  $reds = 0
  $null = Wait-Until { $script:reds = [F]::Red($main, $pane); $script:reds -gt 200 } 20000
  Check ($reds -gt 200 -and (Get-Retrs 'slow-red.png') -eq 2) 'the pane opened again copies it again' "$reds red pixels; RETRs of slow-red.png: $(Get-Retrs 'slow-red.png')"

  # F5 is another listing: the file is copied again, never shown from the copy made before. (What the copy holds is
  # what Windows' FTP folder reads: it may answer from its own cache without asking the server again, 2026-12-21.)
  $old = @(Get-Copies '*.txt' | ForEach-Object { $_.Name })
  Send-Command 4
  Start-Sleep -Milliseconds 1500
  $null = Wait-Until { (Get-Names) -contains 'hello.txt' } 20000
  foreach ($k in 0x24, 0x28) { $null = [F]::PostMessage($list, 0x100, [IntPtr]$k, [IntPtr]::Zero) }
  $fresh = @()
  $null = Wait-Until { $script:fresh = @(Get-Copies '*.txt' | Where-Object { $old -notcontains $_.Name }); $script:fresh.Count -ge 1 -and [F]::EditText($edit) -like 'hello from the ftp root*' } 15000
  Check ($fresh.Count -ge 1 -and @(Get-Copies '*.txt').Count -eq 1) 'F5 copies the file again' ("copies before F5: {0}; after: {1}" -f ($old -join ', '), (@(Get-Copies '*.txt' | ForEach-Object { $_.Name }) -join ', '))
  $null = [F]::PostMessage($list, 0x100, [IntPtr]0x24, [IntPtr]::Zero); Start-Sleep -Milliseconds 300  # Home: docs selected again

  $opened = [F]::Select($list, 'docs')
  Start-Sleep -Milliseconds 300
  if ($opened) { Send-Command 7 }
  $inDocs = Wait-Until { (Get-Names) -contains 'inner.txt' } 20000
  Check ($inDocs -and $opened) 'a subfolder opens with Enter' ('items: ' + ((Get-Names) -join ', ') + '; ' + (Shown))
  Check (-not (Shown).Contains($Secret)) 'subfolder: the title has no password' (Shown)
  Send-Command 3
  Check (Wait-Until { (Get-Names) -contains 'hello.txt' } 20000) 'Up returns to the root' (((Get-Names) -join ', ') + '; ' + (Shown))

  # Dual pane (F9 101, one tab: both panes on the root): the preview follows the focused pane. red.png picked in the
  # first list, Focus other pane (105) and hello.txt picked in the second: its text, no red; 105 again: red.png again.
  foreach ($k in 0x24, 0x28, 0x28) { $null = [F]::PostMessage($list, 0x100, [IntPtr]$k, [IntPtr]::Zero) }
  $null = Wait-Until { [F]::Red($main, $pane) -gt 200 } 15000
  Send-Command 101
  $list2 = [IntPtr]::Zero
  $null = Wait-Until { $script:list2 = [F]::GetDlgItem($main, 1101); $script:list2 -ne [IntPtr]::Zero -and @([F]::Names($script:list2)) -contains 'hello.txt' } 20000
  Send-Command 105; Start-Sleep -Milliseconds 300
  foreach ($k in 0x24, 0x28) { $null = [F]::PostMessage($list2, 0x100, [IntPtr]$k, [IntPtr]::Zero) }
  $text2 = ''; $reds2 = -1
  $second = Wait-Until { $script:text2 = [F]::EditText([F]::FindWindowEx($pane, [IntPtr]::Zero, 'Edit', $null)); $script:reds2 = [F]::Red($main, $pane); $script:text2 -like 'hello from the ftp root*' -and $script:reds2 -lt 50 } 15000
  Send-Command 105
  $reds1 = 0
  $first = Wait-Until { $script:reds1 = [F]::Red($main, $pane); $script:reds1 -gt 200 } 15000
  Check ($list2 -ne [IntPtr]::Zero -and $second -and $first) 'dual pane: the preview follows the focused pane' "second pane, hello.txt: $($text2.Length) chars, $reds2 red pixels; first pane again: $reds1 red pixels; $(Shown)"
  Send-Command 101; Start-Sleep -Milliseconds 500

  # A refused login: a message that names the place without the password, and the tab stays where it was.
  # Another user name: with the user it is logged in as, the shell can answer from the connection it holds and
  # never ask the server (seen once in seven runs: no login in the server's log, and the folder opened).
  Go "ftp://not-$User`:$Wrong@127.0.0.1:$Port/docs/"
  $box = [IntPtr]::Zero
  $null = Wait-Until { $script:box = [F]::Popup([uint32]$app.Id, $main); $script:box -ne [IntPtr]::Zero } 30000
  $said = if ($box -ne [IntPtr]::Zero) { [F]::AllText($box) } else { '' }
  $refused = @(Get-Content $ServerLog | Where-Object { $_ -match "login REFUSED for not-$User" }).Count -gt 0
  Check ($box -ne [IntPtr]::Zero -and $refused -and $said -match '127\.0\.0\.1' -and -not $said.Contains($Wrong)) 'a refused login says so without the password' "$said; window class '$(if ($box -ne [IntPtr]::Zero) { [F]::Class($box) })'; refused in the server's log: $refused"
  if ($box -ne [IntPtr]::Zero) { $null = [F]::PostMessage($box, 0x10, [IntPtr]::Zero, [IntPtr]::Zero); Start-Sleep -Milliseconds 500 }
  Check ((Get-Names) -contains 'hello.txt' -and -not (Shown).Contains($Wrong)) 'after it the tab still shows the root' (((Get-Names) -join ', ') + '; ' + (Shown))

  Go 'C:\Windows\Web'
  Check (Wait-Until { [F]::Text($main) -like 'Web*' } 8000) 'leaves FTP for a local folder' (Shown)

  # The search box: Down in it empty offers the past searches without the one holding a password, and an address
  # with a password searched for is not kept (the profile check below reads searches.txt).
  $search = [F]::GetDlgItem($main, 109)
  Send-Command 28; Start-Sleep -Milliseconds 400
  $null = [F]::PostMessage($search, 0x100, [IntPtr]0x28, [IntPtr]::Zero)
  $pop = [IntPtr]::Zero
  $null = Wait-Until { $script:pop = [F]::FindWindowEx([IntPtr]::Zero, [IntPtr]::Zero, 'FileboxSuggest', $null); $script:pop -ne [IntPtr]::Zero } 3000
  $offered = if ($pop -ne [IntPtr]::Zero) { @([F]::Names($pop)) } else { @() }
  Check (($offered -join '|') -eq 'plain search') 'the search box never offers a search holding a password' ("offered: " + (($offered | ForEach-Object { $_.Replace($Secret, '<password>') }) -join ' | '))
  $null = [F]::PostMessage($search, 0x100, [IntPtr]0x1B, [IntPtr]::Zero); Start-Sleep -Milliseconds 300
  $null = [F]::SendText($search, 0x0C, [IntPtr]::Zero, "ftp://${User}:$Secret@127.0.0.1:$Port/")
  $null = [F]::PostMessage($search, 0x100, [IntPtr]0x0D, [IntPtr]::Zero); Start-Sleep -Milliseconds 1500
  $null = [F]::PostMessage($list, 0x100, [IntPtr]0x1B, [IntPtr]::Zero); Start-Sleep -Milliseconds 500

  # Copying out is the shell's copy engine whoever asks; asked from this process, since the app's Copy needs the clipboard.
  try {
    $shell = New-Object -ComObject Shell.Application
    $out = Join-Path $Work 'out'
    $item = $shell.NameSpace($url).Items() | Where-Object { $_.Name -like 'hello*' } | Select-Object -First 1
    $shell.NameSpace($out).CopyHere($item, 0x614)
    $copy = Join-Path $out 'hello.txt'
    $null = Wait-Until { (Test-Path $copy) -and ((Get-ChildItem -LiteralPath $copy).Length -gt 0) } 15000
    $len = if (Test-Path $copy) { (Get-ChildItem -LiteralPath $copy).Length } else { -1 }
    $same = (Test-Path $copy) -and ((Get-FileHash $copy).Hash -eq (Get-FileHash (Join-Path $Root 'hello.txt')).Hash)
    Check $same 'the shell copies a file out' "bytes written: $len of $((Get-ChildItem (Join-Path $Root 'hello.txt')).Length)"
  } catch { Check $false 'the shell copies a file out' $_.Exception.Message }

  # Closed normally, so the session and recent files are written; then no file may hold either password.
  $null = [F]::PostMessage($main, 0x10, [IntPtr]::Zero, [IntPtr]::Zero)
  $null = $app.WaitForExit(8000)
  $files = @(Get-ChildItem -Path (Join-Path $Work 'profile'), (Join-Path $Work 'local') -Recurse -File)
  # A file another process holds open (a lock file) is skipped.
  $hits = @($files | Where-Object { try { $bytes = [IO.File]::ReadAllBytes($_.FullName) } catch { return $false }; $text = [Text.Encoding]::UTF8.GetString($bytes) + [Text.Encoding]::Unicode.GetString($bytes); $text.Contains($Secret) -or $text.Contains($Wrong) })
  Check ($hits.Count -eq 0) 'no file of the profile holds a password' ("$($files.Count) files; hits: " + (($hits | ForEach-Object { $_.Name }) -join ', '))
  $recent = Join-Path $Work 'profile\filebox\recent.txt'
  $kept = if (Test-Path $recent) { (Get-Content $recent) -join ' | ' } else { '' }
  Check ($kept -match "ftp://$User@127\.0\.0\.1:$Port/docs/") 'the recent list keeps the place, without the password' $kept
  $logins = @(Get-Content $ServerLog | Where-Object { $_ -match 'login (ok|REFUSED)' } | ForEach-Object { ($_ -split 'login ')[1] })
  $results.Add('INFO server logins: ' + ($logins -join '; '))
  $results.Add('INFO server reads: ' + (@(Get-Content $ServerLog | Where-Object { $_ -match ' RETR ' } | ForEach-Object { ($_ -split ' ', 2)[1] }) -join '; '))
} finally {
  foreach ($k in $saved.Keys) { [Environment]::SetEnvironmentVariable($k, $saved[$k]) }
  if ($app -and -not $app.HasExited) { $app.Kill() }
  # With its children: `python` can be a launcher (py, a venv) whose interpreter is the process that listens.
  # Through cmd: under ErrorActionPreference Stop, PowerShell 5.1 throws on a native command's stderr line.
  if ($server -and -not $server.HasExited) { & cmd.exe /c "taskkill /T /F /PID $($server.Id) >nul 2>&1" }
  $results | Where-Object { $_ -like 'INFO *' } | ForEach-Object { $_ }
  Start-Sleep -Milliseconds 300
  Remove-Item -LiteralPath $Work -Recurse -Force -ErrorAction SilentlyContinue
  Remove-Item "HKCU:\Software\filebox-test\ftp$PID" -Recurse -Force -ErrorAction SilentlyContinue
  $added = @([F]::HistoryUrls() | Where-Object { $_ -match $OwnUrl -and $HistoryBefore -notcontains $_ })
  foreach ($u in $added) { try { [F]::ForgetUrl($u) } catch {} }
  $left = @([F]::HistoryUrls() | Where-Object { $_ -match $OwnUrl -and $HistoryBefore -notcontains $_ })
  "INFO the history rows this run added, taken back: $($added.Count) ($($added -join ', ')); left: $($left.Count)"
}
if ($results -match '^FAIL') { exit 1 }
