# filebox smoke test. Windows PowerShell 5.1. Prints one PASS/FAIL/SKIP line per check; exits 1 on any FAIL
# (and, with -NoSkip, on any SKIP), else 0.
#   -Exe <path>    the filebox.exe to test (default target\release\filebox.exe)
#   -Only <regex>  runs just the checks whose names match
#   -NoSkip        a SKIP counts as a failure (the release run)
#   -UserState     lets 'pin' and 'home-open' change this user's Quick Access, Recent list and an HKCU file class
#                  (each restored afterwards); without it they SKIP. Use it on CI or a test account.
#   -Screenshots   also writes docs\screenshots\dark.png, light.png and home.png (rendered with PrintWindow)
#   -Hosted        a hosted CI runner: SKIPs the checks in $DesktopOnly below (real input, the foreground, the user's
#                  Explorer shell, timings budgeted for a known machine); every other check is driven by window
#                  messages to the app's own windows and runs as usual
# To run it while you use the PC: scripts\headless.ps1 scripts\smoke.ps1 (a hidden desktop; -Hosted is implied there).
# Safety: the app runs on a scratch %APPDATA% and %LOCALAPPDATA% (so the crash check's minidump lands there),
# scratch install folder, Start menu and Startup folders and scratch registry base, all removed and the environment
# restored at the end; it is driven by window messages to its own windows. The scratch profiles say language=en,
# since the checks read English text. The one real input (the dnd check's mouse drag) is sent only after 5 s with
# no keyboard or mouse input, only while the foreground window belongs to the process this script started, and the
# button is pressed and released only over that process's window. The
# clipboard is restored after the checks that use it, only Explorer windows showing a folder this script created
# are closed, and the share check closes only a sheet that filebox or the share host owns.
param([switch]$Screenshots, [string]$Only, [string]$Exe = (Join-Path (Split-Path $PSScriptRoot -Parent) 'target\release\filebox.exe'),
  [switch]$NoSkip, [switch]$UserState, [switch]$Hosted)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Windows.Forms, System.Drawing, Microsoft.VisualBasic, UIAutomationClient, UIAutomationTypes
Add-Type @'
using System; using System.Text; using System.Runtime.InteropServices; using System.Collections.Generic;
public static class W {
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern IntPtr FindWindowEx(IntPtr p, IntPtr a, string cls, string title);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern IntPtr FindWindow(string cls, string title);
  [DllImport("user32.dll")] public static extern IntPtr SendMessage(IntPtr h, uint m, IntPtr w, IntPtr l);
  [DllImport("user32.dll")] public static extern IntPtr SendMessageTimeout(IntPtr h, uint m, IntPtr w, IntPtr l, uint flags, uint ms, out IntPtr result);
  [DllImport("user32.dll", CharSet=CharSet.Unicode, EntryPoint="SendMessageW")] public static extern IntPtr SendText(IntPtr h, uint m, IntPtr w, string l);
  [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr h, uint m, IntPtr w, IntPtr l);
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] public static extern int GetWindowTextLength(IntPtr h);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetWindowText(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  public delegate bool EnumProc(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc f, IntPtr l);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetClassName(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] public static extern bool EnumChildWindows(IntPtr p, EnumProc f, IntPtr l);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
  // The first visible window of `pid` with no owner, as Process.MainWindowHandle, but never the touch keyboard's
  // "UAC Input Indicator" windows, which Windows puts into every program on a hidden desktop (headless.ps1).
  public static IntPtr MainOf(uint pid) {
    IntPtr found = IntPtr.Zero;
    EnumWindows((h, l) => {
      uint p; GetWindowThreadProcessId(h, out p);
      if (p != pid || !IsWindowVisible(h) || GetWindow(h, 4) != IntPtr.Zero) return true;
      var s = new StringBuilder(64); GetClassName(h, s, 64);
      if (s.ToString().StartsWith("UAC")) return true;
      found = h; return false;
    }, IntPtr.Zero);
    return found;
  }
  public static IntPtr GetAncestorParent(IntPtr h) { return GetAncestor(h, 1); }
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern IntPtr GetProp(IntPtr h, string name);
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
  [DllImport("gdi32.dll")] public static extern IntPtr CreateRectRgn(int l, int t, int r, int b);
  [DllImport("gdi32.dll")] public static extern bool DeleteObject(IntPtr h);
  [DllImport("user32.dll")] public static extern int GetWindowRgn(IntPtr h, IntPtr rgn);
  [DllImport("dwmapi.dll")] public static extern int DwmGetWindowAttribute(IntPtr h, int attr, out RECT r, int size);
  [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr h, IntPtr dc, uint flags);
  [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool MoveWindow(IntPtr h, int x, int y, int w, int hh, bool repaint);
  [DllImport("user32.dll")] public static extern uint GetDpiForWindow(IntPtr h);
  [StructLayout(LayoutKind.Sequential)] public struct SCROLLINFO { public uint cbSize, fMask; public int nMin, nMax; public uint nPage; public int nPos, nTrackPos; }
  [DllImport("user32.dll")] public static extern bool GetScrollInfo(IntPtr h, int nBar, ref SCROLLINFO info);
  [DllImport("user32.dll")] public static extern bool IsWindowEnabled(IntPtr h);
  [DllImport("user32.dll")] public static extern int GetWindowLong(IntPtr h, int i);
  // Which of `dlg`'s push buttons is styled BS_DEFPUSHBUTTON, Enter's button: "1 of 2 (&Yes)"; "none of 2" when none
  // is. By place: a task dialog's buttons have no control id and read in the Windows display language.
  public static string DefaultButton(IntPtr dlg) {
    int n = 0; string d = null;
    EnumChildWindows(dlg, (h, l) => {
      var c = new StringBuilder(16); GetClassName(h, c, 16);
      int type = GetWindowLong(h, -16) & 0xF;
      // BS_PUSHBUTTON 0, BS_DEFPUSHBUTTON 1; a check box that is a window of its own does not count.
      if (c.ToString() != "Button" || type > 1) return true;
      n++;
      if (d == null && type == 1) { var s = new StringBuilder(64); GetWindowText(h, s, 64); d = n + " of {0} (" + s + ")"; }
      return true;
    }, IntPtr.Zero);
    return d == null ? "none of " + n : string.Format(d, n);
  }
  [DllImport("kernel32.dll", CharSet=CharSet.Unicode)] public static extern int GetApplicationRestartSettings(IntPtr p, StringBuilder cmd, ref uint size, out uint flags);
  // The direct child of `parent` with window class `cls` that answers SendMessage(msg, w) with >= 0.
  public static IntPtr ChildAnswering(IntPtr parent, string cls, uint msg, int w) {
    IntPtr h = IntPtr.Zero;
    while ((h = FindWindowEx(parent, h, cls, null)) != IntPtr.Zero) { if ((long)SendMessage(h, msg, (IntPtr)w, IntPtr.Zero) >= 0) return h; }
    return IntPtr.Zero;
  }
  // Region type of a window's region: 0 none (ERROR), 1 NULLREGION, 2 SIMPLEREGION, 3 COMPLEXREGION (rounded).
  public static int RegionType(IntPtr h) { IntPtr r = CreateRectRgn(0, 0, 0, 0); int t = GetWindowRgn(h, r); DeleteObject(r); return t; }
  public static int Width(IntPtr h) { RECT r; GetWindowRect(h, out r); return r.R - r.L; }
  // First descendant of `parent` whose window class contains `cls`.
  public static IntPtr FindDescendant(IntPtr parent, string cls) {
    IntPtr found = IntPtr.Zero;
    EnumChildWindows(parent, (h, l) => {
      var sb = new StringBuilder(128); GetClassName(h, sb, 128);
      if (sb.ToString().Contains(cls)) { found = h; return false; }
      return true;
    }, IntPtr.Zero);
    return found;
  }
  public static int Left(IntPtr h) { RECT r; GetWindowRect(h, out r); return r.L; }
  // The visible direct child Edit of `parent` (the search box; the address Edit stays hidden until Ctrl+L).
  public static IntPtr VisibleEdit(IntPtr parent) {
    IntPtr h = IntPtr.Zero;
    while ((h = FindWindowEx(parent, h, "Edit", null)) != IntPtr.Zero) { if (IsWindowVisible(h)) return h; }
    return IntPtr.Zero;
  }
  // The RAR5 fixture of crates/core/src/archive.rs tests: one file docs/a.txt holding "hello".
  static uint Crc32(byte[] d) {
    uint c = 0xFFFFFFFF;
    foreach (byte b in d) { c ^= b; for (int k = 0; k < 8; k++) c = (c & 1) != 0 ? (c >> 1) ^ 0xEDB88320 : c >> 1; }
    return ~c;
  }
  static void Vint(List<byte> o, ulong v) {
    while (true) { byte b = (byte)(v & 0x7F); v >>= 7; if (v == 0) { o.Add(b); return; } o.Add((byte)(b | 0x80)); }
  }
  static byte[] Header(byte[] body) {
    var after = new List<byte>(); Vint(after, (ulong)body.Length); after.AddRange(body);
    var h = new List<byte>(BitConverter.GetBytes(Crc32(after.ToArray()))); h.AddRange(after); return h.ToArray();
  }
  public static byte[] Rar5() {
    byte[] name = Encoding.ASCII.GetBytes("docs/a.txt");
    var f = new List<byte> { 2, 0x02 };
    foreach (ulong v in new ulong[] { 5, 0, 5, 0x20, 0, 0, (ulong)name.Length }) Vint(f, v);
    f.AddRange(name);
    var rar = new List<byte> { 0x52, 0x61, 0x72, 0x21, 0x1A, 0x07, 0x01, 0x00 };
    rar.AddRange(Header(new byte[] { 1, 0, 0 }));
    rar.AddRange(Header(f.ToArray()));
    rar.AddRange(Encoding.ASCII.GetBytes("hello"));
    rar.AddRange(Header(new byte[] { 5, 0, 0 }));
    return rar.ToArray();
  }
  [DllImport("shell32.dll", CharSet=CharSet.Unicode)] public static extern void SHAddToRecentDocs(uint flags, string path);
  [DllImport("dwmapi.dll", EntryPoint="DwmGetWindowAttribute")] static extern int DwmGetInt(IntPtr h, int attr, out int v, int size);
  // DWMWA_CLOAKED: the shell keeps hidden app frames "visible" but cloaked.
  public static bool Cloaked(IntPtr h) { int v; return DwmGetInt(h, 14, out v, 4) == 0 && v != 0; }
  [StructLayout(LayoutKind.Sequential)] public struct POINT { public int X, Y; }
  [DllImport("user32.dll")] public static extern bool GetCursorPos(out POINT p);
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] public static extern int GetSystemMetrics(int i);
  [StructLayout(LayoutKind.Sequential)] struct MOUSEINPUT { public int dx, dy; public uint data, flags, time; public IntPtr extra; }
  [StructLayout(LayoutKind.Sequential)] struct INPUT { public uint type; public MOUSEINPUT mi; }  // 40 bytes on x64, as SendInput checks
  [DllImport("user32.dll")] static extern uint SendInput(uint n, INPUT[] inputs, int size);
  static void Mouse(uint flags, int x, int y) {
    // Absolute coordinates over the virtual desktop, 0..65535.
    int vx = GetSystemMetrics(76), vy = GetSystemMetrics(77), vw = GetSystemMetrics(78), vh = GetSystemMetrics(79);
    var i = new INPUT { type = 0, mi = new MOUSEINPUT { dx = (int)((x - vx) * 65535L / (vw - 1)), dy = (int)((y - vy) * 65535L / (vh - 1)), flags = flags | 0x8000 | 0x4000 | 0x0001 } };
    SendInput(1, new[] { i }, Marshal.SizeOf(typeof(INPUT)));
  }
  [StructLayout(LayoutKind.Sequential)] struct LASTINPUTINFO { public uint cbSize, dwTime; }
  [DllImport("user32.dll")] static extern bool GetLastInputInfo(ref LASTINPUTINFO i);
  // Milliseconds since the last keyboard or mouse input on this desktop (anyone's).
  public static uint IdleMs() { var i = new LASTINPUTINFO { cbSize = 8 }; GetLastInputInfo(ref i); return unchecked((uint)Environment.TickCount - i.dwTime); }
  // True when the foreground window belongs to process `pid`.
  public static bool OwnsForeground(uint pid) { uint p; GetWindowThreadProcessId(GetForegroundWindow(), out p); return p == pid; }
  [DllImport("user32.dll")] static extern IntPtr WindowFromPoint(POINT p);
  [DllImport("user32.dll")] static extern IntPtr GetAncestor(IntPtr h, uint flags);
  [DllImport("user32.dll")] public static extern IntPtr GetWindow(IntPtr h, uint cmd);
  // True when the top-level window (GA_ROOT) under screen point (x, y) belongs to process `pid`.
  public static bool Ours(uint pid, int x, int y) {
    IntPtr h = GetAncestor(WindowFromPoint(new POINT { X = x, Y = y }), 2);
    uint p = 0; if (h != IntPtr.Zero) GetWindowThreadProcessId(h, out p);
    return h != IntPtr.Zero && p == pid;
  }
  // Set by Drag when it was cut short and had nowhere of `pid`'s to release: the button is still down.
  public static bool Stuck;
  // A real mouse drag (SendInput): press at (x1, y1), `steps` moves over `ms` to (x2, y2), release. Every event is
  // sent only while process `pid` owns the foreground, and the press and every release only where Ours is true;
  // false when that stopped. A drag cut short is released at the last point it passed that was over `pid`'s window
  // (re-checked there), so a drop lands only in filebox; if that point is no longer ours it is not released at
  // all and Stuck is set.
  public static bool Drag(uint pid, int x1, int y1, int x2, int y2, int steps, int ms) {
    Stuck = false;
    if (!OwnsForeground(pid) || !Ours(pid, x1, y1)) return false;
    Mouse(0, x1, y1); System.Threading.Thread.Sleep(50);
    if (!OwnsForeground(pid) || !Ours(pid, x1, y1)) return false;
    Mouse(0x0002, x1, y1);
    int lx = x1, ly = y1;
    for (int k = 1; k <= steps; k++) {
      System.Threading.Thread.Sleep(ms / steps);
      if (!OwnsForeground(pid)) return Abort(pid, lx, ly);
      int x = x1 + (x2 - x1) * k / steps, y = y1 + (y2 - y1) * k / steps;
      Mouse(0, x, y);
      if (Ours(pid, x, y)) { lx = x; ly = y; }
    }
    System.Threading.Thread.Sleep(100);
    if (!OwnsForeground(pid) || !Ours(pid, x2, y2)) return Abort(pid, lx, ly);
    Mouse(0x0004, x2, y2);
    return true;
  }
  static bool Abort(uint pid, int x, int y) {
    Mouse(0, x, y);
    if (Ours(pid, x, y)) Mouse(0x0004, x, y); else Stuck = true;
    return false;
  }
  [DllImport("user32.dll")] public static extern IntPtr GetDlgItem(IntPtr h, int id);
  [DllImport("kernel32.dll")] static extern IntPtr OpenProcess(uint access, bool inherit, uint pid);
  [DllImport("kernel32.dll")] static extern IntPtr VirtualAllocEx(IntPtr p, IntPtr a, UIntPtr size, uint type, uint protect);
  [DllImport("kernel32.dll")] static extern bool VirtualFreeEx(IntPtr p, IntPtr a, UIntPtr size, uint type);
  [DllImport("kernel32.dll")] static extern bool WriteProcessMemory(IntPtr p, IntPtr a, int[] buf, UIntPtr n, out UIntPtr done);
  [DllImport("kernel32.dll")] static extern bool ReadProcessMemory(IntPtr p, IntPtr a, int[] buf, UIntPtr n, out UIntPtr done);
  [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr h);
  [DllImport("user32.dll")] public static extern bool ClientToScreen(IntPtr h, ref POINT p);
  // Row i's bounds in screen pixels: LVM_GETITEMRECT (LVIR_BOUNDS) with the RECT in the list's own process.
  public static RECT ItemRect(IntPtr list, int i) {
    uint pid; GetWindowThreadProcessId(list, out pid);
    IntPtr p = OpenProcess(0x0008 | 0x0010 | 0x0020, false, pid);
    IntPtr mem = VirtualAllocEx(p, IntPtr.Zero, (UIntPtr)16, 0x3000, 0x04);
    int[] buf = { 0, 0, 0, 0 }; UIntPtr n;
    WriteProcessMemory(p, mem, buf, (UIntPtr)16, out n);
    SendMessage(list, 0x100E, (IntPtr)i, mem);
    ReadProcessMemory(p, mem, buf, (UIntPtr)16, out n);
    VirtualFreeEx(p, mem, UIntPtr.Zero, 0x8000); CloseHandle(p);
    var a = new POINT { X = buf[0], Y = buf[1] }; ClientToScreen(list, ref a);
    return new RECT { L = a.X, T = a.Y, R = a.X + buf[2] - buf[0], B = a.Y + buf[3] - buf[1] };
  }
  // First top-level window of process `pid` with window class `cls`.
  public static IntPtr FindOfProcess(uint pid, string cls) {
    IntPtr found = IntPtr.Zero;
    EnumWindows((h, l) => {
      uint p; GetWindowThreadProcessId(h, out p);
      var sb = new StringBuilder(64); GetClassName(h, sb, 64);
      if (p == pid && sb.ToString() == cls) { found = h; return false; }
      return true;
    }, IntPtr.Zero);
    return found;
  }
  // Like FindOfProcess, only a visible window (a popup menu's #32768 stays around hidden after it closes).
  public static IntPtr VisibleOfProcess(uint pid, string cls) {
    IntPtr found = IntPtr.Zero;
    EnumWindows((h, l) => {
      uint p; GetWindowThreadProcessId(h, out p);
      var sb = new StringBuilder(64); GetClassName(h, sb, 64);
      if (p == pid && sb.ToString() == cls && IsWindowVisible(h)) { found = h; return false; }
      return true;
    }, IntPtr.Zero);
    return found;
  }
  [DllImport("kernel32.dll", EntryPoint="WriteProcessMemory")] static extern bool WriteBytes(IntPtr p, IntPtr a, byte[] buf, UIntPtr n, out UIntPtr done);
  [DllImport("kernel32.dll", EntryPoint="ReadProcessMemory")] static extern bool ReadBytes(IntPtr p, IntPtr a, byte[] buf, UIntPtr n, out UIntPtr done);
  // Sends list message `msg` for row `i` with an LVITEMW built in the list's own process (x64 layout: mask, iItem,
  // iSubItem, state at 12, stateMask at 16, pszText at 24 pointing at a 520-character buffer after the 88-byte item,
  // cchTextMax at 32); returns the text the list wrote to that buffer.
  static string ItemCall(IntPtr list, uint msg, int i, int state, int mask, int sub = 0) {
    uint pid; GetWindowThreadProcessId(list, out pid);
    IntPtr p = OpenProcess(0x0008 | 0x0010 | 0x0020, false, pid);
    IntPtr mem = VirtualAllocEx(p, IntPtr.Zero, (UIntPtr)(88 + 1040), 0x3000, 0x04);
    var b = new byte[88 + 1040]; UIntPtr n;
    BitConverter.GetBytes(1).CopyTo(b, 0);  // LVIF_TEXT
    BitConverter.GetBytes(i).CopyTo(b, 4);
    BitConverter.GetBytes(sub).CopyTo(b, 8);
    BitConverter.GetBytes(state).CopyTo(b, 12);
    BitConverter.GetBytes(mask).CopyTo(b, 16);
    BitConverter.GetBytes((long)mem + 88).CopyTo(b, 24);
    BitConverter.GetBytes(520).CopyTo(b, 32);
    WriteBytes(p, mem, b, (UIntPtr)b.Length, out n);
    SendMessage(list, msg, (IntPtr)i, mem);
    ReadBytes(p, mem, b, (UIntPtr)b.Length, out n);
    VirtualFreeEx(p, mem, UIntPtr.Zero, 0x8000); CloseHandle(p);
    string s = Encoding.Unicode.GetString(b, 88, 1040); int z = s.IndexOf('\0');
    return z < 0 ? s : s.Substring(0, z);
  }
  // Row i's Name (LVM_GETITEMTEXTW).
  public static string ItemText(IntPtr list, int i) { return ItemCall(list, 0x1073, i, 0, 0); }
  // Row i's text in column `sub`.
  public static string SubText(IntPtr list, int i, int sub) { return ItemCall(list, 0x1073, i, 0, 0, sub); }
  // LVM_SETITEMSTATE: row i (-1 every row) takes `state` in the bits of `mask` (LVIS_FOCUSED 1, LVIS_SELECTED 2).
  public static void SetItemState(IntPtr list, int i, int state, int mask) { ItemCall(list, 0x102B, i, state, mask); }
  [DllImport("user32.dll")] static extern int GetMenuItemCount(IntPtr m);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern int GetMenuString(IntPtr m, uint item, StringBuilder s, int n, uint flags);
  [DllImport("user32.dll")] static extern uint GetMenuState(IntPtr m, uint item, uint flags);
  // The entries of popup menu window `menu` (#32768), read from its HMENU (MN_GETHMENU): "-" for a separator, else
  // the text without & and accelerator; "*" before the highlighted one.
  public static string[] MenuEntries(IntPtr menu) {
    IntPtr m = SendMessage(menu, 0x1E1, IntPtr.Zero, IntPtr.Zero);
    var r = new List<string>();
    int n = GetMenuItemCount(m);
    for (int i = 0; i < n; i++) {
      uint st = GetMenuState(m, (uint)i, 0x400);
      var sb = new StringBuilder(256); GetMenuString(m, (uint)i, sb, 256, 0x400);
      // MF_SEPARATOR (0x800) only off a submenu, whose high byte is its item count; MF_HILITE 0x80.
      bool sep = (st & 0x10) == 0 && (st & 0x800) != 0;
      r.Add(((st & 0x80) != 0 ? "*" : "") + (sep ? "-" : sb.ToString().Split('\t')[0].Replace("&", "")));
    }
    return r.ToArray();
  }
  [DllImport("shell32.dll", CharSet=CharSet.Unicode)] static extern int SHParseDisplayName(string name, IntPtr bc, out IntPtr pidl, uint sfgao, out uint attrs);
  [DllImport("shell32.dll")] static extern int SHOpenFolderAndSelectItems(IntPtr folder, uint n, IntPtr[] items, uint flags);
  [DllImport("shell32.dll")] static extern uint ILGetSize(IntPtr pidl);
  [DllImport("shell32.dll")] static extern IntPtr ILFindLastID(IntPtr pidl);
  [DllImport("ole32.dll")] static extern void CoTaskMemFree(IntPtr p);
  [ComImport, Guid("85CB6900-4D95-11CF-960C-0080C7F4EE85"), InterfaceType(ComInterfaceType.InterfaceIsDual)]
  interface IShellWindows {
    int Count { get; }
    [return: MarshalAs(UnmanagedType.IDispatch)] object Item(object index);
    [return: MarshalAs(UnmanagedType.IUnknown)] object NewEnum();
    int Register([MarshalAs(UnmanagedType.IDispatch)] object disp, int hwnd, int swClass);
    int RegisterPending(int thread, ref object loc, ref object root, int swClass);
    void Revoke(int cookie);
    void OnNavigate(int cookie, ref object loc);
    void OnActivated(int cookie, [MarshalAs(UnmanagedType.VariantBool)] bool active);
    [return: MarshalAs(UnmanagedType.IDispatch)] object FindWindowSW(ref object loc, ref object root, int swClass, out int hwnd, int options);
  }
  static IntPtr Pidl(string path) { IntPtr p; uint a; return SHParseDisplayName(path, IntPtr.Zero, out p, 0, out a) == 0 ? p : IntPtr.Zero; }
  // The window the shell's window list (IShellWindows) has at folder `path` (SWC_BROWSER), or zero. Asks nothing of it.
  public static IntPtr ShownAt(string path) {
    IntPtr p = Pidl(path); if (p == IntPtr.Zero) return IntPtr.Zero;
    var bytes = new byte[ILGetSize(p)]; Marshal.Copy(p, bytes, 0, bytes.Length); CoTaskMemFree(p);
    var sw = (IShellWindows)Activator.CreateInstance(Type.GetTypeFromCLSID(new Guid("9BA05972-F6A8-11CF-A442-00A0C90A8F39")));
    object loc = bytes, root = null; int hwnd = 0;
    try { sw.FindWindowSW(ref loc, ref root, 1, out hwnd, 0); } catch {} finally { Marshal.ReleaseComObject(sw); }
    return (IntPtr)hwnd;
  }
  // "Show in folder" as programs ask it: SHOpenFolderAndSelectItems on `names` in folder `dir`; the HRESULT.
  public static int ShowItems(string dir, string[] names) {
    IntPtr folder = Pidl(dir); var full = new IntPtr[names.Length]; var kids = new IntPtr[names.Length];
    for (int i = 0; i < names.Length; i++) { full[i] = Pidl(System.IO.Path.Combine(dir, names[i])); kids[i] = ILFindLastID(full[i]); }
    int hr = SHOpenFolderAndSelectItems(folder, (uint)kids.Length, kids, 0);
    CoTaskMemFree(folder); foreach (var f in full) CoTaskMemFree(f);
    return hr;
  }
}
'@

# Window rects in physical pixels, like the app's own layout.
$null = [W]::SetProcessDPIAware()
if (-not (Test-Path $Exe)) { Write-Output "FAIL startup exe missing: $Exe"; exit 1 }
$Exe = (Resolve-Path $Exe).Path
# %TEMP% can be a short name (RUNNER~1 on CI); the app shows and stores long ones, and the checks compare with them.
Add-Type -Namespace FileboxSmoke -Name Long -MemberDefinition '[DllImport("kernel32.dll", CharSet = CharSet.Unicode)] public static extern int GetLongPathNameW(string path, System.Text.StringBuilder buffer, int size);'
$longTemp = New-Object System.Text.StringBuilder 1024
if ([FileboxSmoke.Long]::GetLongPathNameW($env:TEMP, $longTemp, 1024) -gt 0) { $env:TEMP = $longTemp.ToString() }
# Every variable this script sets, as found, put back in the finally at the end.
$SavedEnv = @{}
foreach ($n in 'APPDATA', 'LOCALAPPDATA', 'FILEBOX_INSTALL_DIR', 'FILEBOX_REG_BASE', 'FILEBOX_PROGRAMS_DIR', 'FILEBOX_STARTUP_DIR', 'FILEBOX_CRASH_AFTER_MS', 'FILEBOX_TEXT_SCALE', 'FILEBOX_FOLDER_HANDLER') { $SavedEnv[$n] = [Environment]::GetEnvironmentVariable($n) }
$RealLocalAppData = $env:LOCALAPPDATA
# A settings folder for a run: `filebox\settings.ini` with language=en, since the checks match English text.
# Main window captions contain only the folder/display name; dialogs retain their own titles.
function New-Profile($path) {
  Remove-Item $path -Recurse -Force -ErrorAction SilentlyContinue
  New-Item -ItemType Directory -Path (Join-Path $path 'filebox') -Force | Out-Null
  Set-Content -Path (Join-Path $path 'filebox\settings.ini') -Value "[general]`r`nlanguage=en`r`n"
}
# Every launch runs on a scratch %APPDATA%: the user's settings and window.txt stay untouched, and the single-instance
# hand-off (one instance per settings folder) never reaches a filebox the user has open. A scratch %LOCALAPPDATA%
# takes the crash check's minidump. Each scratch path holds 'filebox-smoke-', which the cleanup requires.
$ScratchAppData = Join-Path $env:TEMP "filebox-smoke-profile-$PID"
$ScratchLocal = Join-Path $env:TEMP "filebox-smoke-local-$PID"
# Any install or register flow a launch reaches writes here, never to the real install folder or HKCU\Software.
$ScratchInstall = Join-Path $env:TEMP "filebox-smoke-install-$PID"
$ScratchReg = "Software\filebox-test\$PID"
$TestRootExisted = Test-Path 'HKCU:\Software\filebox-test'
$script:fails = 0; $script:skips = 0
try {
# The whole run, unindented: the finally at the end restores the environment and removes the scratch state.
New-Profile $ScratchAppData
New-Item -ItemType Directory -Path $ScratchLocal -Force | Out-Null
$env:APPDATA = $ScratchAppData; $env:LOCALAPPDATA = $ScratchLocal
$env:FILEBOX_INSTALL_DIR = Join-Path $ScratchInstall 'app'; $env:FILEBOX_REG_BASE = $ScratchReg
# The Start menu and Startup shortcuts, so the install checks see them made and removed (never the real folders).
$env:FILEBOX_PROGRAMS_DIR = Join-Path $ScratchInstall 'Programs'; $env:FILEBOX_STARTUP_DIR = Join-Path $ScratchInstall 'Startup'
New-Item -ItemType Directory -Path $env:FILEBOX_PROGRAMS_DIR, $env:FILEBOX_STARTUP_DIR -Force | Out-Null
function Out-Check($status, $name, $detail) {
  if ($status -eq 'FAIL') { $script:fails++ } elseif ($status -eq 'SKIP') { $script:skips++ }
  Write-Output ("{0} {1} {2}" -f $status, $name, ($detail -replace '\s+', ' '))
}
# The clipboard's formats as a detached copy (Windows PowerShell runs STA, as the clipboard needs).
# shortcut: formats .NET cannot read back (some private ones) are lost; fine for a test session's clipboard.
function Save-Clipboard {
  $d = New-Object System.Windows.Forms.DataObject
  try {
    $src = [System.Windows.Forms.Clipboard]::GetDataObject()
    if ($src) { foreach ($f in $src.GetFormats($false)) { try { $v = $src.GetData($f, $false); if ($null -ne $v) { $d.SetData($f, $false, $v) } } catch {} } }
  } catch {}
  $d
}
function Restore-Clipboard($d) {
  try { if (@($d.GetFormats()).Count) { [System.Windows.Forms.Clipboard]::SetDataObject($d, $true) } else { [System.Windows.Forms.Clipboard]::Clear() } } catch {}
}
function Start-App($arg) {
  if ($arg) { $p = Start-Process -FilePath $Exe -ArgumentList ('"{0}"' -f $arg) -PassThru } else { $p = Start-Process -FilePath $Exe -PassThru }
  $null = $p.Handle  # cache handle so ExitCode works after exit
  $p
}
function Get-Main($p) {
  for ($i = 0; $i -lt 100; $i++) {
    $p.Refresh(); if ($p.HasExited) { return [IntPtr]::Zero }
    $m = [W]::MainOf([uint32]$p.Id); if ($m -ne [IntPtr]::Zero) { return $m }
    Start-Sleep -Milliseconds 50
  }
  [IntPtr]::Zero
}
function Get-Title($h) {
  $n = [W]::GetWindowTextLength($h); $sb = New-Object System.Text.StringBuilder ($n + 2)
  $null = [W]::GetWindowText($h, $sb, $sb.Capacity); $sb.ToString()
}
function Get-List($m) { [W]::FindWindowEx($m, [IntPtr]::Zero, 'SysListView32', $null) }
function Get-Count($m) {
  $l = Get-List $m; if ($l -eq [IntPtr]::Zero) { return -1 }
  [int][W]::SendMessage($l, 0x1004, [IntPtr]::Zero, [IntPtr]::Zero)
}
function Wait-Until([scriptblock]$cond, $ms) {
  $sw = [Diagnostics.Stopwatch]::StartNew()
  while ($sw.ElapsedMilliseconds -lt $ms) { if (& $cond) { return $true }; Start-Sleep -Milliseconds 50 }
  [bool](& $cond)
}
function Set-Foreground($m) {
  for ($i = 0; $i -lt 3; $i++) {
    try { [Microsoft.VisualBasic.Interaction]::AppActivate($script:cur.Id) } catch {}
    $null = [W]::SetForegroundWindow($m); Start-Sleep -Milliseconds 300
    if ([W]::GetForegroundWindow() -eq $m) { return $true }
  }
  $false
}
# PrintWindow of `h` (the window itself, nothing else on screen) as a Bitmap; the caller disposes it.
function Get-WindowBitmap($h) {
  $r = New-Object W+RECT; $null = [W]::GetWindowRect($h, [ref]$r)
  $bmp = New-Object System.Drawing.Bitmap ($r.R - $r.L), ($r.B - $r.T)
  $g = [System.Drawing.Graphics]::FromImage($bmp)
  $hdc = $g.GetHdc(); $null = [W]::PrintWindow($h, $hdc, 2); $g.ReleaseHdc($hdc); $g.Dispose()  # PW_RENDERFULLCONTENT
  $bmp
}
# `child`'s window rect relative to `parent`'s window rect.
function Get-RelativeRect($child, $parent) {
  $c = New-Object W+RECT; $p = New-Object W+RECT
  $null = [W]::GetWindowRect($child, [ref]$c); $null = [W]::GetWindowRect($parent, [ref]$p)
  @{ L = $c.L - $p.L; T = $c.T - $p.T; R = $c.R - $p.L; B = $c.B - $p.T }
}
function Stop-App($p) { if ($p) { try { if (-not $p.HasExited) { $p.Kill(); $p.WaitForExit(2000) | Out-Null } } catch {} } }
function Get-Explorers { $r = @{}; foreach ($w in (New-Object -ComObject Shell.Application).Windows()) { try { $r[[int64]$w.HWND] = $w } catch {} }; $r }
# Explorer windows new since `before` that show `path`, a folder this script created: no other window is ours to close.
# Compared by the folder's own name, unique to this run ($PID), since %TEMP% may be spelled with 8.3 names.
function Get-NewExplorersAt($before, $path) {
  $leaf = Split-Path $path.TrimEnd('\') -Leaf
  @((Get-Explorers).GetEnumerator() | Where-Object { -not $before.ContainsKey($_.Key) -and $(try { (Split-Path $_.Value.Document.Folder.Self.Path.TrimEnd('\') -Leaf) -eq $leaf } catch { $false }) })
}
function Close-NewExplorers($before, $path) { foreach ($k in (Get-NewExplorersAt $before $path)) { try { $k.Value.Quit() } catch {} } }

# The checks that need an interactive desktop someone could be using, with why; -Hosted skips them.
$DesktopOnly = @{
  'perf'            = 'a time budget for a known machine (scripts\bench-results.md), not a shared runner'
  'handoff'         = 'a time budget for a known machine, not a shared runner'
  'explorer-hotkey' = "opens a window in the user's Explorer shell"
  'share'           = 'takes the foreground and needs the shell''s share sheet'
  'dnd'             = 'real mouse input over the foreground window'
  'views-tip'       = 'moves the real pointer over the foreground window'
  'desktop-send-to-zip' = "needs the session's Explorer desktop"
}
if ($env:FILEBOX_HEADLESS) {
  $Hosted = $true
  foreach ($n in 'show-in-folder', 'show-in-folder-folded', 'show-in-folder-filtered') { $DesktopOnly[$n] = "the shell's window list holds only windows of the normal desktop" }
}
# Runs one check: $body returns @(status, detail). Process in $script:cur is always killed.
function Run-Check($name, [scriptblock]$body) {
  if ($Only -and $name -notmatch $Only) { return }
  if ($Hosted -and $DesktopOnly.ContainsKey($name)) { Out-Check 'SKIP' $name "-Hosted: $($DesktopOnly[$name])"; return }
  $script:cur = $null
  try { $r = & $body; Out-Check $r[0] $name $r[1] }
  catch { Out-Check 'FAIL' $name ("exception: " + $_.Exception.Message) }
  finally { Stop-App $script:cur }
}
function Launch($arg) {
  $script:cur = Start-App $arg
  $script:main = Get-Main $script:cur
  $script:main -ne [IntPtr]::Zero
}

# Launches with APPDATA pointed at a fresh scratch folder: a first run on profile defaults (settings.ini holds only
# language=en), real settings untouched. %LOCALAPPDATA% stays the run's scratch one.
function Launch-Fresh($arg) {
  $script:fake = Join-Path $env:TEMP "filebox-smoke-appdata-$PID"
  New-Profile $script:fake
  $appdata = $env:APPDATA
  try { $env:APPDATA = $script:fake; Launch $arg } finally { $env:APPDATA = $appdata }
}
function Remove-Fresh { Stop-App $script:cur; Start-Sleep -Milliseconds 200; Remove-Item $script:fake -Recurse -Force -ErrorAction SilentlyContinue }
# Like Launch-Fresh, with a raw argument string (several arguments).
function Launch-FreshArgs($argline) {
  $script:fake = Join-Path $env:TEMP "filebox-smoke-appdata-$PID"
  New-Profile $script:fake
  $appdata = $env:APPDATA
  try {
    $env:APPDATA = $script:fake
    $script:cur = Start-Process -FilePath $Exe -ArgumentList $argline -PassThru; $null = $script:cur.Handle
    $script:main = Get-Main $script:cur
  } finally { $env:APPDATA = $appdata }
  $script:main -ne [IntPtr]::Zero
}
# Sidebar rows: WM_APP+0x41 puts row i's target in the sidebar's window text (-1 past the last row), WM_APP+0x40
# answers row i's client top. Rows fill in from a worker thread.
# [NullString]: PowerShell passes $null to a string parameter as "", which only matches windows without text.
function Get-Sidebar { [W]::FindWindowEx($script:main, [IntPtr]::Zero, 'FileboxSidebar', [NullString]::Value) }
function Get-RowTargets($sb) {
  $out = @()
  for ($i = 0; $i -lt 200; $i++) { if ([int][W]::SendMessage($sb, 0x8041, [IntPtr]$i, [IntPtr]::Zero) -lt 0) { break }; $out += (Get-Title $sb) }
  , $out
}
# Index of the first row whose target is $target (case-insensitive), waiting up to $ms for it; -1 if none.
function Find-Row($sb, $target, $ms) {
  $script:rowIndex = -1
  $null = Wait-Until { $t = Get-RowTargets $sb; for ($i = 0; $i -lt $t.Count; $i++) { if ($t[$i] -eq $target) { $script:rowIndex = $i; return $true } }; $false } $ms
  $script:rowIndex
}
# Posts a click (or, with -Right, a right-click) in the middle of sidebar row $i.
function Click-Row($sb, $i, [switch]$Right) {
  $top = [int][W]::SendMessage($sb, 0x8040, [IntPtr]$i, [IntPtr]::Zero)
  $at = [IntPtr]((($top + 10) -shl 16) -bor [int]([W]::Width($sb) / 2))
  if ($Right) { $null = [W]::PostMessage($sb, 0x205, [IntPtr]::Zero, $at) }
  else { $null = [W]::PostMessage($sb, 0x201, [IntPtr]1, $at); $null = [W]::PostMessage($sb, 0x202, [IntPtr]0, $at) }
  $top
}
function Get-Status { Get-Title ([W]::FindWindowEx($script:main, [IntPtr]::Zero, 'FileboxStatus', [NullString]::Value)) }
$QuickAccess = 'shell:::{679f85cb-0220-4080-b29b-5540cc05aab6}'
function Get-QuickAccess { @((New-Object -ComObject Shell.Application).NameSpace($QuickAccess).Items() | ForEach-Object { $_.Path }) }
# Home's name, or $null where the shell has no Home (the Windows 10 generation, #32). There the app starts at This PC
# (nav.rs fallback_of) and its Home page shows Quick Access, so the checks that start on Home start on that.
$HomeName = try { (New-Object -ComObject Shell.Application).NameSpace('shell:::{F874310E-B6B7-47DC-BC84-B9E6B38F5903}').Self.Name } catch { $null }
$StartName = if ($HomeName) { $HomeName } else { (New-Object -ComObject Shell.Application).NameSpace('shell:MyComputerFolder').Self.Name }
$HomeStart = if ($HomeName) { $null } else { $QuickAccess }

# The command a shortcut sends (main.rs CMD_*), posted as WM_COMMAND: no real keys, no foreground needed.
function Send-Command($cmd) { $null = [W]::PostMessage($script:main, 0x111, [IntPtr]$cmd, [IntPtr]::Zero); 'WM_COMMAND' }
# Ctrl+L, the path into the address Edit (ID_ADDR 100) and Enter, as the commands they send.
function Go-Address($path) {
  $null = Send-Command 5; Start-Sleep -Milliseconds 300
  $null = [W]::SendText([W]::GetDlgItem($script:main, 100), 0x0C, [IntPtr]::Zero, $path)
  $null = Send-Command 7
}

# perf, preview and search list this folder of 100,000 empty files; made once if missing.
$Bench = Join-Path $env:TEMP 'filebox-bench'
if (-not (Test-Path $Bench)) {
  New-Item -ItemType Directory -Path $Bench -Force | Out-Null
  for ($i = 0; $i -lt 100000; $i++) { [IO.File]::WriteAllText((Join-Path $Bench ('file{0:D6}.txt' -f $i)), '') }
}

# Every machine that runs this has the Visual C++ runtime, so only the exe's import names show that it needs it.
Run-Check 'no-vc-runtime' {
  $s = [Text.Encoding]::ASCII.GetString([IO.File]::ReadAllBytes($Exe))
  $dlls = @([regex]::Matches($s, '(?i)(msvcp|vcruntime|concrt|ucrtbase|api-ms-win-crt)[\w-]*\.dll') | ForEach-Object { $_.Value } | Sort-Object -Unique)
  if ($dlls) { @('FAIL', "the exe needs $($dlls -join ', ')") } else { @('PASS', 'the exe needs no Visual C++ runtime DLL') }
}

Run-Check 'startup' {
  if (-not (Launch $null)) { return @('FAIL', 'no main window within 5 s') }
  # A cold first start lists Home after more than 3 s on a hosted arm64 runner (seen once): waited for.
  Start-Sleep -Seconds 3; $null = Wait-Until { (Get-Count $script:main) -ge 1 } 12000; $script:cur.Refresh()
  $t = Get-Title $script:main; $c = Get-Count $script:main
  if ($script:cur.HasExited) { return @('FAIL', 'process exited') }
  if ($t -eq $StartName -and $c -ge 1) { @('PASS', "title='$t' count=$c") } else { @('FAIL', "title='$t' count=$c") }
}

Run-Check 'perf' {
  $sw = [Diagnostics.Stopwatch]::StartNew()
  $script:cur = Start-App (Join-Path $env:TEMP 'filebox-bench')
  $last = -1; $main = [IntPtr]::Zero
  while ($sw.ElapsedMilliseconds -lt 10000) {
    if ($main -eq [IntPtr]::Zero) { $main = [W]::MainOf([uint32]$script:cur.Id) }
    else { $last = Get-Count $main; if ($last -eq 100000) { break } }
    Start-Sleep -Milliseconds 50
  }
  $ms = $sw.ElapsedMilliseconds
  if ($last -ne 100000) { return @('FAIL', "count never reached 100000, last=$last") }
  if ($ms -lt 2500) { @('PASS', "${ms} ms") } else { @('FAIL', "${ms} ms (limit 2500)") }
}

Run-Check 'columns' {
  if (-not (Launch 'C:\Windows')) { return @('FAIL', 'no main window within 5 s') }
  $ok = Wait-Until { (Get-Count $script:main) -ge 1 } 3000
  $hdr = [W]::FindWindowEx((Get-List $script:main), [IntPtr]::Zero, 'SysHeader32', $null)
  $h = if ($hdr -eq [IntPtr]::Zero) { -1 } else { [int][W]::SendMessage($hdr, 0x1200, [IntPtr]::Zero, [IntPtr]::Zero) }
  $c = Get-Count $script:main
  if ($ok -and $h -ge 4) { @('PASS', "columns=$h count=$c") } else { @('FAIL', "columns=$h count=$c") }
}

Run-Check 'keyboard-nav' {
  if (-not (Launch 'C:\Windows')) { return @('FAIL', 'no main window within 5 s') }
  Wait-Until { (Get-Count $script:main) -ge 1 } 3000 | Out-Null
  $orig = Get-Title $script:main
  # Backspace and Alt+Left, as the commands they send (CMD_UP, CMD_BACK).
  $null = Send-Command 3
  $a = Wait-Until { (Get-Title $script:main) -ne $orig } 2000
  $up = Get-Title $script:main
  $null = Send-Command 1
  $b = Wait-Until { (Get-Title $script:main) -eq $orig } 2000
  if ($a -and $b) { @('PASS', "'$orig' -> up '$up' -> back") }
  else { @('FAIL', "A(up)=$a B(back)=$b orig='$orig' now='$(Get-Title $script:main)'") }
}

Run-Check 'address-nav' {
  if (-not (Launch 'C:\Windows')) { return @('FAIL', 'no main window within 5 s') }
  Wait-Until { (Get-Count $script:main) -ge 1 } 3000 | Out-Null
  $orig = Get-Title $script:main
  # The address Edit stays hidden behind the breadcrumb until Ctrl+L.
  Go-Address 'C:\Users'
  $ok = Wait-Until { (Get-Title $script:main) -ne $orig -and (Get-Count $script:main) -ge 1 } 2000
  $t = Get-Title $script:main; $c = Get-Count $script:main
  if ($ok) { @('PASS', "Ctrl+L, 'C:\Users', Enter: '$orig' -> '$t' count=$c") }
  else { @('FAIL', "title='$t' count=$c") }
}

Run-Check 'live-update' {
  $dir = Join-Path $env:TEMP "filebox-smoke-$PID"
  New-Item -ItemType Directory -Path $dir -Force | Out-Null
  try {
    if (-not (Launch $dir)) { return @('FAIL', 'no main window within 5 s') }
    Start-Sleep -Seconds 2; $c0 = Get-Count $script:main
    if ($c0 -ne 0) { return @('FAIL', "initial count=$c0, expected 0") }
    Set-Content -Path (Join-Path $dir 'a.txt') -Value 'x'
    $ok = Wait-Until { (Get-Count $script:main) -eq 1 } 2000
    $c1 = Get-Count $script:main
    if ($ok) { @('PASS', "count 0 -> $c1") } else { @('FAIL', "count after create=$c1") }
  } finally { Stop-App $script:cur; Start-Sleep -Milliseconds 200; Remove-Item $dir -Recurse -Force -ErrorAction SilentlyContinue }
}

Run-Check 'fallback-embedded' {
  # A name that does not resolve: an error box and no Explorer window (folders that exist but cannot be
  # listed open in the embedded Explorer view instead of explorer.exe).
  $before = Get-Explorers
  try {
    if (-not (Launch-Fresh 'shell:::{11111111-2222-3333-4444-555555555555}')) { return @('FAIL', 'no main window within 5 s') }
    Start-Sleep -Seconds 3; $script:cur.Refresh()
    $alive = -not $script:cur.HasExited
    $newExp = @((Get-Explorers).Keys | Where-Object { -not $before.ContainsKey($_) }).Count
    $dlg = [W]::FindOfProcess([uint32]$script:cur.Id, '#32770')
    if ($dlg -ne [IntPtr]::Zero) { $null = [W]::PostMessage($dlg, 0x10, [IntPtr]::Zero, [IntPtr]::Zero) }
    $d = "explorer windows new=$newExp; filebox dialog appeared=$($dlg -ne [IntPtr]::Zero)"
    if ($alive -and $newExp -eq 0) { @('PASS', "alive after 3 s; $d") } else { @('FAIL', "alive=$alive; $d") }
  } finally { Remove-Fresh }
}

Run-Check 'explorer-hotkey' {
  # A folder of its own, so the Explorer window it opens is known to be this check's.
  $dir = Join-Path $env:TEMP "filebox-smoke-hotkey-$PID"
  New-Item -ItemType Directory -Path $dir -Force | Out-Null
  $before = Get-Explorers
  try {
    if (-not (Launch $dir)) { return @('FAIL', 'no main window within 5 s') }
    Start-Sleep -Milliseconds 500
    # Ctrl+Shift+E, as the command it sends (CMD_EXPLORER).
    $null = Send-Command 6
    $ok = Wait-Until { @(Get-NewExplorersAt $before $dir).Count -gt 0 } 4000
  } finally { Close-NewExplorers $before $dir; Stop-App $script:cur; Start-Sleep -Milliseconds 200; Remove-Item $dir -Recurse -Force -ErrorAction SilentlyContinue }
  if ($ok) { @('PASS', "Ctrl+Shift+E opened an Explorer window on $dir") }
  else { @('FAIL', "no new Explorer window on $dir within 4 s") }
}

Run-Check 'tabs' {
  if (-not (Launch 'C:\Windows')) { return @('FAIL', 'no main window within 5 s') }
  Wait-Until { (Get-Count $script:main) -ge 1 } 3000 | Out-Null
  $orig = Get-Title $script:main; $c0 = Get-Count $script:main
  $strip = [W]::FindWindowEx($script:main, [IntPtr]::Zero, 'FileboxTabs', $null)
  if ($strip -eq [IntPtr]::Zero) { return @('FAIL', 'no FileboxTabs child window') }
  # Ctrl+T (CMD_NEW_TAB) opens the start place (Home on a scratch profile; its name is localized: ask the shell), not a copy.
  $want = $StartName
  $null = Send-Command 10
  Start-Sleep -Milliseconds 300
  $ok = Wait-Until { (Get-Title $script:main) -eq "$want" -and (Get-Count $script:main) -gt 0 } 2000
  $t = Get-Title $script:main; $c = Get-Count $script:main
  $alive = -not $script:cur.HasExited
  if ($alive -and $ok) { @('PASS', "FileboxTabs present; after Ctrl+T title '$orig' -> '$t' (want '$want') count=$c") }
  else { @('FAIL', "alive=$alive title '$orig' -> '$t' count $c0 -> $c") }
}

Run-Check 'tabs-directory-identity' {
  # Two directory owners: the system drive and This PC. Entering the drive
  # from This PC must activate the existing owner and leave This PC available.
  $shell = New-Object -ComObject Shell.Application
  $root = $env:SystemDrive + '\'
  $drive = $shell.NameSpace($root).Self.Name
  $pc = $shell.NameSpace('shell:MyComputerFolder').Self.Name
  if (-not (Launch 'shell:MyComputerFolder')) { return @('FAIL', 'no main window within 5 s') }
  if (-not (Wait-Until { (Get-Title $script:main) -eq $pc -and (Get-Count $script:main) -gt 0 } 5000)) {
    return @('FAIL', 'This PC did not settle')
  }
  Go-Address $root
  if (-not (Wait-Until { (Get-Title $script:main) -eq $drive -and (Get-Count $script:main) -gt 0 } 5000)) {
    return @('FAIL', 'system drive did not settle')
  }
  $second = Start-App 'shell:MyComputerFolder'
  try {
    if (-not $second.WaitForExit(5000)) { return @('FAIL', 'second launch did not forward') }
    if (-not (Wait-Until { (Get-Title $script:main) -eq $pc -and (Get-Count $script:main) -gt 0 } 5000)) {
      return @('FAIL', 'second This PC tab did not settle')
    }
    Go-Address $root
    if (-not (Wait-Until { (Get-Title $script:main) -eq $drive } 5000)) {
      return @('FAIL', 'navigation did not activate the drive owner')
    }
    $null = Send-Command 12
    $kept = Wait-Until { (Get-Title $script:main) -eq $pc } 3000
    $null = Send-Command 12
    $cycled = Wait-Until { (Get-Title $script:main) -eq $drive } 3000
    if ($kept -and $cycled) { @('PASS', 'This PC -> drive reused owner; two-tab cycle preserved both') }
    else { @('FAIL', "This PC preserved=$kept drive cycle=$cycled") }
  } finally { Stop-App $second }
}

Run-Check 'tabs-win-e-window' {
  # A launch that names no place (Win+E, the taskbar icon, Start) while a window is open: a tab there by default, a
  # window of its own with "Open Win+E in a new window". A folder named on the command line stays a tab either way.
  $script:fake = Join-Path $env:TEMP "filebox-smoke-appdata-$PID"
  $out = @(); $ok = $true
  foreach ($on in 'false', 'true') {
    New-Profile $script:fake
    Set-Content -Path (Join-Path $script:fake 'filebox\settings.ini') -Value "[general]`r`nprofile=default`r`nlanguage=en`r`n[profile default]`r`nwin_e_window=$on`r`n"
    $appdata = $env:APPDATA; $bare = $null; $named = $null
    try {
      $env:APPDATA = $script:fake
      if (-not (Launch $env:TEMP)) { return @('FAIL', "on=${on}: no first window within 5 s") }
      $null = Wait-Until { (Get-Title $script:main) -ne '' } 3000
      $bare = Start-Process -FilePath $Exe -PassThru; $null = $bare.Handle
      $bareGone = $bare.WaitForExit(5000)
      $bareWindow = (-not $bareGone) -and (Get-Main $bare) -ne [IntPtr]::Zero
      $named = Start-Process -FilePath $Exe -ArgumentList ('"{0}"' -f $env:TEMP) -PassThru; $null = $named.Handle
      $namedGone = $named.WaitForExit(5000)
    } finally { $env:APPDATA = $appdata; Stop-App $bare; Stop-App $named; Stop-App $script:cur }
    $out += "win_e_window=${on}: no place handed off=$bareGone own window=$bareWindow; a folder handed off=$namedGone"
    if ($on -eq 'false') { $ok = $ok -and $bareGone -and $namedGone } else { $ok = $ok -and $bareWindow -and $namedGone }
  }
  Start-Sleep -Milliseconds 200; Remove-Item $script:fake -Recurse -Force -ErrorAction SilentlyContinue
  if ($ok) { @('PASS', ($out -join '; ')) } else { @('FAIL', ($out -join '; ')) }
}

Run-Check 'single-instance' {
  if (-not (Launch 'C:\Windows')) { return @('FAIL', 'no main window within 5 s') }
  Wait-Until { (Get-Count $script:main) -ge 1 } 3000 | Out-Null
  $orig = Get-Title $script:main
  $second = Start-App 'C:\Users'
  try {
    $exited = $second.WaitForExit(3000)
    $script:cur.Refresh(); $alive = -not $script:cur.HasExited
    # While the new tab loads its title is the typed path; once loaded, the shell's name for it.
    $want = (New-Object -ComObject Shell.Application).NameSpace('C:\Users').Self.Name
    $changed = Wait-Until { (Get-Title $script:main) -eq $want -and (Get-Count $script:main) -ge 1 } 3000
    $t = Get-Title $script:main
    if ($exited -and $alive -and $changed) { @('PASS', "second exited, first alive, title '$orig' -> '$t' (new tab)") }
    else { @('FAIL', "second exited=$exited first alive=$alive title '$orig' -> '$t'") }
  } finally { Stop-App $second }
}

Run-Check 'theme' {
  # A first run: point APPDATA at an empty folder so the real settings are untouched.
  $appdata = $env:APPDATA
  $fake = Join-Path $env:TEMP "filebox-smoke-appdata-$PID"
  Remove-Item $fake -Recurse -Force -ErrorAction SilentlyContinue
  New-Item -ItemType Directory -Path $fake -Force | Out-Null
  $dir = Join-Path $fake 'filebox'
  try {
    $env:APPDATA = $fake
    if (-not (Launch 'C:\Windows')) { return @('FAIL', 'no main window within 5 s') }
    $env:APPDATA = $appdata
    Start-Sleep -Seconds 1
    $missing = @('settings.ini', 'themes\dark.ini', 'themes\light.ini', 'icons\default\folder.png') | Where-Object { -not (Test-Path (Join-Path $dir $_)) }
    $null = [W]::PostMessage($script:main, 0x10, [IntPtr]::Zero, [IntPtr]::Zero)
    if (-not $script:cur.WaitForExit(3000)) { return @('FAIL', 'did not exit within 3 s of WM_CLOSE') }
    $win = Test-Path (Join-Path $dir 'window.txt'); $ses = Test-Path (Join-Path $dir 'session.txt')
    if (@($missing).Count -eq 0 -and $win -and $ses) { @('PASS', 'first run wrote settings.ini, themes\dark.ini, themes\light.ini, icons\default\*.png; exit wrote window.txt, session.txt') }
    else { @('FAIL', "missing=$($missing -join ',') window.txt=$win session.txt=$ses") }
  } finally { $env:APPDATA = $appdata; Stop-App $script:cur; Remove-Item $fake -Recurse -Force -ErrorAction SilentlyContinue }
}

Run-Check 'cli-help' {
  $script:cur = Start-Process -FilePath $Exe -ArgumentList '--help' -PassThru
  $null = $script:cur.Handle
  $script:dlg = [IntPtr]::Zero
  Wait-Until { $script:dlg = [W]::FindOfProcess([uint32]$script:cur.Id, '#32770'); $script:dlg -ne [IntPtr]::Zero } 3000 | Out-Null
  if ($script:dlg -eq [IntPtr]::Zero) { return @('FAIL', 'no #32770 dialog within 3 s') }
  $title = Get-Title $script:dlg
  $null = [W]::PostMessage($script:dlg, 0x10, [IntPtr]::Zero, [IntPtr]::Zero)
  if ($script:cur.WaitForExit(3000)) { @('PASS', "dialog '$title' shown; process exited after it closed") }
  else { @('FAIL', "dialog '$title' shown; process still running 3 s after closing it") }
}

Run-Check 'placement' {
  $f = Join-Path $env:APPDATA 'filebox\window.txt'
  $prev = if (Test-Path $f) { (Get-Item $f).LastWriteTimeUtc } else { [datetime]::MinValue }
  if (-not (Launch 'C:\Windows')) { return @('FAIL', 'no main window within 5 s') }
  Start-Sleep -Seconds 2
  $null = [W]::PostMessage($script:main, 0x10, [IntPtr]::Zero, [IntPtr]::Zero)
  if (-not $script:cur.WaitForExit(3000)) { return @('FAIL', 'did not exit within 3 s of WM_CLOSE') }
  $code = $script:cur.ExitCode
  if (-not (Test-Path $f)) { return @('FAIL', "exit=$code, window.txt missing") }
  $raw = (Get-Content $f -Raw).Trim()
  $tok = @($raw -split '[\s,;]+' | Where-Object { $_ })
  $fresh = (Get-Item $f).LastWriteTimeUtc -gt $prev
  $good = ($tok.Count -eq 5) -and (@($tok | Where-Object { $_ -notmatch '^-?\d+$' }).Count -eq 0)
  if ($code -eq 0 -and $good -and $fresh) { @('PASS', "exit=0 window.txt='$raw'") }
  else { @('FAIL', "exit=$code ints=$($tok.Count) wellformed=$good freshly written=$fresh content='$raw'") }
}
Run-Check 'tree' {
  try {
    if (-not (Launch-Fresh 'C:\Windows')) { return @('FAIL', 'no main window within 5 s') }
    Wait-Until { (Get-Count $script:main) -ge 1 } 3000 | Out-Null
    # Use a roomy client so the two navigation regions dock and have space
    # to grow rather than hitting the adaptive minimum or maximum.
    $dpi = [W]::GetDpiForWindow($script:main)
    $dip = { param($v) [int][Math]::Floor(($v * $dpi + 48) / 96) }
    $null = [W]::MoveWindow($script:main, 20, 10, (& $dip 1350), (& $dip 720), $true)
    # More > Folder tree (command 30) shows the tree right of the sidebar.
    $null = [W]::PostMessage($script:main, 0x111, [IntPtr]30, [IntPtr]::Zero)
    # The control creates its inner SysTreeView32 a moment after itself.
    $found = Wait-Until { $script:nstc = [W]::FindDescendant($script:main, 'NamespaceTreeControl'); $script:nstc -ne [IntPtr]::Zero -and [W]::FindDescendant($script:main, 'SysTreeView32') -ne [IntPtr]::Zero } 3000
    $tv = [W]::FindDescendant($script:main, 'SysTreeView32')
    if (-not $found -or $tv -eq [IntPtr]::Zero) { return @('FAIL', "NamespaceTreeControl found=$found SysTreeView32=$($tv -ne [IntPtr]::Zero)") }
    # The splitter starts at the tree's right edge, not the list's left
    # (the list is inset inside its card). Translate the screen rectangle
    # into the MAIN CLIENT coordinates expected by WM_LBUTTONDOWN.
    $list = Get-List $script:main; $side = Get-Sidebar
    $docked = Wait-Until { [W]::IsWindowVisible($script:nstc) -and ([W]::Left($script:nstc) - [W]::Left($side)) -gt 100 -and ([W]::Left($list) - [W]::Left($script:nstc)) -gt 100 } 3000
    if (-not $docked) { return @('FAIL', 'tree and sidebar did not dock beside the list in the roomy client') }
    $origin = New-Object W+POINT; $null = [W]::ClientToScreen($script:main, [ref]$origin)
    $tr = New-Object W+RECT; $null = [W]::GetWindowRect($script:nstc, [ref]$tr)
    $x0 = [W]::Left($list)
    $x = $tr.R - $origin.X + 1
    $y = [int](($tr.T + $tr.B) / 2) - $origin.Y
    $drag = & $dip 100
    $lp = { param($xx) [IntPtr](($y -shl 16) -bor ($xx -band 0xFFFF)) }
    $null = [W]::PostMessage($script:main, 0x201, [IntPtr]1, (& $lp $x))
    $null = [W]::PostMessage($script:main, 0x200, [IntPtr]1, (& $lp ($x + $drag)))
    $null = [W]::PostMessage($script:main, 0x202, [IntPtr]0, (& $lp ($x + $drag)))
    $null = Wait-Until { [W]::Left($list) -ne $x0 } 2000
    $moved = [W]::Left($list) - $x0
    # Ctrl+B hides only the sidebar; More > Folder tree again hides the tree.
    $how = Send-Command 23
    $sideGone = Wait-Until { -not [W]::IsWindowVisible($side) } 2000
    $treeStays = [W]::IsWindowVisible($script:nstc)
    $null = Send-Command 30
    $hidden = Wait-Until { -not [W]::IsWindowVisible($script:nstc) } 2000
    $drop = [W]::GetProp($list, 'OleDropTargetInterface') -ne [IntPtr]::Zero
    $d = "More > Folder tree showed it beside the sidebar; splitter drag moved the list $moved px; Ctrl+B ($how) hid the sidebar=$sideGone and left the tree=$treeStays; More > Folder tree hid it=$hidden; list drop target registered=$drop"
    if ($moved -ge (& $dip 90) -and $moved -le (& $dip 115) -and $sideGone -and $treeStays -and $hidden -and $drop) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh }
}

Run-Check 'preview' {
  $bench = (Join-Path $env:TEMP 'filebox-bench')
  $first = Join-Path $bench 'file000000.txt'
  # The bench files are empty; the first one gets a line so the preview has something to show.
  if ((Get-Item $first).Length -eq 0) { Set-Content -Path $first -Value 'filebox preview smoke' }
  try {
    if (-not (Launch-Fresh $bench)) { return @('FAIL', 'no main window within 5 s') }
    if (-not (Wait-Until { (Get-Count $script:main) -eq 100000 } 5000)) { return @('FAIL', "count=$(Get-Count $script:main)") }
    $how = Send-Command 24
    $pane = [W]::FindWindowEx($script:main, [IntPtr]::Zero, 'FileboxPreview', $null)
    $shown = Wait-Until { $pane -ne [IntPtr]::Zero -and [W]::IsWindowVisible($pane) } 2000
    if (-not $shown) { return @('FAIL', "Alt+P ($how): FileboxPreview present=$($pane -ne [IntPtr]::Zero) visible=$shown") }
    # Home selects file000000.txt; the pane updates 150 ms after the selection settles.
    $null = [W]::PostMessage((Get-List $script:main), 0x100, [IntPtr]0x24, [IntPtr]::Zero)
    $edit = [W]::FindWindowEx($pane, [IntPtr]::Zero, 'Edit', $null)
    $ok = Wait-Until { [int][W]::SendMessage($edit, 0x0E, [IntPtr]::Zero, [IntPtr]::Zero) -gt 0 } 3000
    $n = [int][W]::SendMessage($edit, 0x0E, [IntPtr]::Zero, [IntPtr]::Zero)
    if ($ok) { @('PASS', "Alt+P ($how) showed FileboxPreview; file000000.txt previewed, Edit holds $n chars") }
    else { @('FAIL', "Alt+P ($how) showed FileboxPreview; Edit text length=$n after selecting file000000.txt") }
  } finally { Remove-Fresh }
}

Run-Check 'home-preview' {
  # The preview pane on Home with a row selected in the list behind it: a Home entry with no detail line crashed the
  # window (an empty string handed to DrawTextW, 2026-11-11).
  try {
    if (-not (Launch-Fresh $HomeStart)) { return @('FAIL', 'no main window within 5 s') }
    Start-Sleep -Milliseconds 1500
    $how = Send-Command 24
    foreach ($k in 0x24, 0x28, 0x28) { $null = [W]::PostMessage((Get-List $script:main), 0x100, [IntPtr]$k, [IntPtr]::Zero); Start-Sleep -Milliseconds 300 }
    Start-Sleep -Milliseconds 1500; $script:cur.Refresh()
    if ($script:cur.HasExited) {
      # Its crash handler started a --recover copy: that one is this check's too.
      Get-CimInstance Win32_Process -Filter "ParentProcessId=$($script:cur.Id)" | Where-Object { $_.ExecutablePath -eq $Exe } | ForEach-Object { Stop-Process -Id $_.ProcessId -ErrorAction SilentlyContinue }
      return @('FAIL', ('Alt+P ({0}) and Home, Down, Down on Home: the process exited with 0x{1:X}' -f $how, $script:cur.ExitCode))
    }
    @('PASS', "Alt+P ($how) and Home, Down, Down on Home: alive after 2 s")
  } finally { Remove-Fresh }
}

Run-Check 'views' {
  try {
    if (-not (Launch-Fresh 'C:\Windows')) { return @('FAIL', 'no main window within 5 s') }
    Wait-Until { (Get-Count $script:main) -ge 1 } 3000 | Out-Null
    $list = Get-List $script:main
    $view = { [int][W]::SendMessage($list, 0x108F, [IntPtr]::Zero, [IntPtr]::Zero) }  # LVM_GETVIEW
    $v0 = & $view
    $how = Send-Command 26
    $icon = Wait-Until { (& $view) -eq 0 } 2000
    $ini = Get-Content (Join-Path $script:fake 'filebox\settings.ini') -Raw
    $saved = $ini -match '(?m)^view=icons\s*$'
    $null = Send-Command 25
    $details = Wait-Until { (& $view) -eq 1 } 2000
    $d = "LVM_GETVIEW $v0 -> Ctrl+Shift+2 ($how) icon=$icon (profile view=icons saved=$saved) -> Ctrl+Shift+6 details=$details"
    if ($v0 -eq 1 -and $icon -and $saved -and $details) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh }
}

Run-Check 'archive' {
  $dir = Join-Path $env:TEMP "filebox-smoke-rar-$PID"
  New-Item -ItemType Directory -Path $dir -Force | Out-Null
  $rar = Join-Path $dir 'smoke.rar'
  [IO.File]::WriteAllBytes($rar, [W]::Rar5())
  try {
    if (-not (Launch-Fresh $rar)) { return @('FAIL', 'no main window within 5 s') }
    $ok = Wait-Until { (Get-Title $script:main) -like '*smoke.rar*' -and (Get-Count $script:main) -eq 1 } 4000
    $t0 = Get-Title $script:main; $c0 = Get-Count $script:main
    if (-not $ok) { return @('FAIL', "title='$t0' count=$c0") }
    # Home + Enter opens the archive's 'docs' directory; Backspace returns to the archive root.
    $list = Get-List $script:main
    $null = [W]::PostMessage($list, 0x100, [IntPtr]0x24, [IntPtr]::Zero)
    $null = [W]::PostMessage($list, 0x100, [IntPtr]0x0D, [IntPtr]::Zero)
    $in = Wait-Until { (Get-Title $script:main) -like 'docs*' -and (Get-Count $script:main) -eq 1 } 2000
    $t1 = Get-Title $script:main
    $null = [W]::PostMessage($list, 0x100, [IntPtr]0x08, [IntPtr]::Zero)
    $out = Wait-Until { (Get-Title $script:main) -like '*smoke.rar*' } 2000
    $d = "'$t0' count=$c0; Enter -> '$t1' ($in); Backspace -> '$(Get-Title $script:main)' ($out)"
    if ($in -and $out) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh; Remove-Item $dir -Recurse -Force -ErrorAction SilentlyContinue }
}

Run-Check 'search' {
  $bench = (Join-Path $env:TEMP 'filebox-bench')
  try {
    if (-not (Launch-Fresh $bench)) { return @('FAIL', 'no main window within 5 s') }
    if (-not (Wait-Until { (Get-Count $script:main) -eq 100000 } 5000)) { return @('FAIL', "count=$(Get-Count $script:main)") }
    $box = [W]::VisibleEdit($script:main)
    if ($box -eq [IntPtr]::Zero) { return @('FAIL', 'no visible search Edit') }
    $null = [W]::SendText($box, 0x0C, [IntPtr]::Zero, 'file00012')
    $null = [W]::PostMessage($box, 0x100, [IntPtr]0x0D, [IntPtr]::Zero)
    Start-Sleep -Seconds 3
    $t = Get-Title $script:main; $c = Get-Count $script:main
    $d = "WM_SETTEXT 'file00012' + Enter: title='$t' count=$c"
    if ($t.StartsWith('Search') -and $c -ge 1 -and $c -le 100000) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh }
}

Run-Check 'search-cli' {
  $bench = (Join-Path $env:TEMP 'filebox-bench')
  try {
    if (-not (Launch-FreshArgs "--search file00012 `"$bench`"")) { return @('FAIL', 'no main window within 5 s') }
    $ok = Wait-Until { (Get-Title $script:main).StartsWith('Search') -and (Get-Count $script:main) -ge 1 } 5000
    $d = "--search file00012: title='$(Get-Title $script:main)' count=$(Get-Count $script:main)"
    if ($ok) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh }
}

Run-Check 'look' {
  try {
    if (-not (Launch-Fresh 'C:\Windows')) { return @('FAIL', 'no main window within 5 s') }
    Wait-Until { (Get-Count $script:main) -ge 1 } 3000 | Out-Null
    $sb = [W]::FindWindowEx($script:main, [IntPtr]::Zero, 'FileboxSidebar', $null)
    if ($sb -eq [IntPtr]::Zero -or -not [W]::IsWindowVisible($sb)) { return @('FAIL', "FileboxSidebar present=$($sb -ne [IntPtr]::Zero), visible=false") }
    # The list card's corners are painted in the frame color (no window region): its corner pixels match the frame
    # beside the card, the card's inside differs.
    $lr = Get-RelativeRect (Get-List $script:main) $script:main
    $bmp = Get-WindowBitmap $script:main
    $px = { param($x, $y) '{0:X6}' -f ($bmp.GetPixel($x, $y).ToArgb() -band 0xFFFFFF) }
    $frame = & $px ($lr.L - 3) ($lr.T + 40); $tl = & $px $lr.L $lr.T; $br = & $px ($lr.R - 1) ($lr.B - 1); $inside = & $px ($lr.L + 40) ($lr.T + 40)
    $bmp.Dispose()
    $rgn = "corners TL=$tl BR=$br frame=$frame inside=$inside"
    $round = $tl -eq $frame -and $br -eq $frame -and $inside -ne $frame
    # Favorites come from Quick Access, which pins Downloads by default.
    $dl = (New-Object -ComObject Shell.Application).NameSpace('shell:Downloads').Self
    $i = Find-Row $sb $dl.Path 5000
    if ($i -lt 0) { return @('FAIL', "list $rgn; no sidebar row for $($dl.Path) after 5 s") }
    $want = $dl.Name
    $top = Click-Row $sb $i
    $went = Wait-Until { (Get-Title $script:main) -eq "$want" } 3000
    $t = Get-Title $script:main
    $how = Send-Command 23
    $hidden = Wait-Until { -not [W]::IsWindowVisible($sb) } 2000
    $d = "FileboxSidebar shown; list $rgn; click on Downloads row $i (y=$top) -> '$t' (want '$want'); Ctrl+B ($how) hid the sidebar=$hidden"
    if ($round -and $went -and $hidden) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh }
}

Run-Check 'home' {
  $homeId = '::{F874310E-B6B7-47DC-BC84-B9E6B38F5903}'
  try {
    # A first run without folders starts at Home (its name is localized: ask the shell).
    if (-not (Launch-Fresh $null)) { return @('FAIL', 'no main window within 5 s') }
    $want = $StartName
    $ok = Wait-Until { (Get-Title $script:main) -eq "$want" -and (Get-Count $script:main) -gt 0 } 3000
    $t = Get-Title $script:main; $c = Get-Count $script:main
    $sb = Get-Sidebar
    $null = Wait-Until { [int][W]::SendMessage($sb, 0x8041, [IntPtr]0, [IntPtr]::Zero) -ge 0 } 5000
    $first = Get-Title $sb
    $d = "title='$t' (want '$want') count=$c; first sidebar row target='$first'"
    # Home is the first sidebar row exactly where the shell has a Home.
    if ($ok -and $first -and (($first -eq $homeId) -eq [bool]$HomeName)) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh }
}

Run-Check 'sidebar-shell' {
  $bin = '::{645FF040-5081-101B-9F08-00AA002F954E}'
  try {
    if (-not (Launch-Fresh 'C:\Windows')) { return @('FAIL', 'no main window within 5 s') }
    $sb = Get-Sidebar
    $c = Find-Row $sb 'C:\' 5000
    $t = Get-RowTargets $sb
    $b = [array]::IndexOf([string[]]$t, $bin)
    # Favorites (Quick Access) come before This PC; This PC's own row heads its drives, and a click opens it.
    $pc = [array]::IndexOf([string[]]$t, '::{20D04FE0-3AEA-1069-A2D8-08002B30309D}')
    $want = (New-Object -ComObject Shell.Application).NameSpace('shell:MyComputerFolder').Self.Name
    if ($pc -ge 0) { $null = Click-Row $sb $pc }
    $opened = ($pc -ge 0) -and (Wait-Until { (Get-Title $script:main) -eq "$want" -and (Get-Count $script:main) -gt 0 } 5000)
    $d = "Recycle Bin row=$b, This PC row=$pc (click opened '$want'=$opened), C:\ row=$c, $($t.Count) rows"
    if ($b -gt 0 -and $pc -gt $b -and $c -gt $pc -and $opened) { @('PASS', $d) } else { @('FAIL', "$d; targets: $($t -join ' | ')") }
  } finally { Remove-Fresh }
}

Run-Check 'loading' {
  $red = '::{F02C1A0D-BE21-4350-88B0-7367FC96EF3C}'
  try {
    if (-not (Launch-Fresh 'C:\Windows')) { return @('FAIL', 'no main window within 5 s') }
    Wait-Until { (Get-Count $script:main) -ge 1 } 3000 | Out-Null
    $sb = Get-Sidebar
    $i = Find-Row $sb $red 5000
    if ($i -lt 0) { return @('FAIL', 'no Network row in the sidebar after 5 s') }
    $want = (New-Object -ComObject Shell.Application).NameSpace("shell:$red").Self.Name
    $null = Click-Row $sb $i
    $sw = [Diagnostics.Stopwatch]::StartNew()
    $seen = $false; $t = ''; $st = ''
    while ($sw.ElapsedMilliseconds -lt 150) {
      $t = Get-Title $script:main; $st = Get-Status
      if ($t -eq "$want" -and $st -like '*Loading*') { $seen = $true; break }
      Start-Sleep -Milliseconds 5
    }
    $ms = $sw.ElapsedMilliseconds
    # Past 120 ms the list is emptied for the skeleton while the status still says Loading.
    $skeleton = Wait-Until { (Get-Count $script:main) -eq 0 -and (Get-Status) -like '*Loading*' } 600
    $d = "click on Network row $i -> title='$t' status='$st' after $ms ms; list emptied for the skeleton=$skeleton"
    if ($seen) { @('PASS', $d) }
    elseif ($t -eq "$want" -and $st -match '^\d+ items?\b' -and $st -notlike '*Loading*') { @('SKIP', "enumeration finished first: $d") }
    else { @('FAIL', $d) }
  } finally { Remove-Fresh }
}

Run-Check 'pin' {
  # Quick Access is the user's own store (the shell ignores the scratch %APPDATA%).
  if (-not $UserState) { return @('SKIP', "changes this user's Quick Access; run with -UserState") }
  $dir = Join-Path $env:TEMP "filebox-smoke-pin-$PID"
  New-Item -ItemType Directory -Path $dir -Force | Out-Null
  try {
    if (-not (Launch-FreshArgs "--select `"$dir`"")) { return @('FAIL', 'no main window within 5 s') }
    $selected = Wait-Until { [int][W]::SendMessage((Get-List $script:main), 0x1032, [IntPtr]::Zero, [IntPtr]::Zero) -ge 1 } 4000
    if (-not $selected) { return @('FAIL', "--select did not select $dir") }
    $how = Send-Command 40
    $pinned = Wait-Until { (Get-QuickAccess) -contains $dir } 4000
    if (-not $pinned) { return @('FAIL', "Ctrl+D ($how): $dir not in Quick Access") }
    # Unpin through the sidebar: right-click the folder's Favorites row; Down four times (the separators are skipped) lands on its own entry
    # after Open, Open in new tab and Open in new window.
    $sb = Get-Sidebar
    $i = Find-Row $sb $dir 4000
    if ($i -lt 0) { return @('FAIL', "Ctrl+D ($how) pinned it, but no sidebar row for it after 4 s") }
    $null = Click-Row $sb $i -Right
    $script:menu = [IntPtr]::Zero
    $null = Wait-Until { $script:menu = [W]::FindOfProcess([uint32]$script:cur.Id, '#32768'); $script:menu -ne [IntPtr]::Zero } 2000
    if ($script:menu -eq [IntPtr]::Zero) { return @('FAIL', "pinned; right-click on row $i showed no popup menu") }
    foreach ($k in 1..4) { $null = [W]::PostMessage($script:menu, 0x100, [IntPtr]0x28, [IntPtr]::Zero) }
    $null = [W]::PostMessage($script:menu, 0x100, [IntPtr]0x0D, [IntPtr]::Zero)
    $gone = Wait-Until { -not ((Get-QuickAccess) -contains $dir) } 4000
    $d = "Ctrl+D ($how) pinned $dir (in Quick Access, sidebar row $i); its Unpin from Home removed it=$gone"
    if ($gone) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally {
    # Leave Quick Access as found, whatever happened above.
    foreach ($it in (New-Object -ComObject Shell.Application).NameSpace($QuickAccess).Items()) { if ($it.Path -eq $dir) { try { $it.InvokeVerb('unpinfromhome') } catch {} } }
    Remove-Fresh; Remove-Item $dir -Recurse -Force -ErrorAction SilentlyContinue
  }
}

# The command bar is the FileboxToolbar that has a Cut button (command 42). WM_APP+0x44 answers a button's state
# (-1 none, 1 enabled, +2 checked), WM_APP+0x45 its center x.
function Get-CmdBar { [W]::ChildAnswering($script:main, 'FileboxToolbar', 0x8044, 42) }
function Get-ButtonState($bar, $cmd) { [int][W]::SendMessage($bar, 0x8044, [IntPtr]$cmd, [IntPtr]::Zero) }
function Click-Button($bar, $cmd) {
  $x = [int][W]::SendMessage($bar, 0x8045, [IntPtr]$cmd, [IntPtr]::Zero)
  $r = New-Object W+RECT; $null = [W]::GetClientRect($bar, [ref]$r)
  $at = [IntPtr]((([int]($r.B / 2)) -shl 16) -bor $x)
  $null = [W]::PostMessage($bar, 0x201, [IntPtr]1, $at); $null = [W]::PostMessage($bar, 0x202, [IntPtr]0, $at)
}

Run-Check 'commandbar' {
  $dir = Join-Path $env:TEMP "filebox-smoke-cmd-$PID"
  New-Item -ItemType Directory -Path $dir -Force | Out-Null
  Set-Content -Path (Join-Path $dir 'file000000.txt') -Value 'x'
  # Copy puts the file on the clipboard: put back what was there.
  $clip = Save-Clipboard
  try {
    if (-not (Launch-Fresh $dir)) { return @('FAIL', 'no main window within 5 s') }
    if (-not (Wait-Until { (Get-Count $script:main) -eq 1 } 4000)) { return @('FAIL', "count=$(Get-Count $script:main)") }
    $bar = Get-CmdBar
    if ($bar -eq [IntPtr]::Zero) { return @('FAIL', 'no FileboxToolbar with a Cut button') }
    $cut0 = Get-ButtonState $bar 42
    # Home selects file000000.txt; the buttons follow the selection.
    $null = [W]::PostMessage((Get-List $script:main), 0x100, [IntPtr]0x24, [IntPtr]::Zero)
    $on = Wait-Until { @(42, 43, 45, 46 | Where-Object { ((Get-ButtonState $bar $_) -band 1) -eq 0 }).Count -eq 0 } 2000
    Click-Button $bar 43
    $paste = Wait-Until { ((Get-ButtonState $bar 44) -band 1) -eq 1 } 3000
    Click-Button $bar 44
    $copied = Wait-Until { (Get-Count $script:main) -eq 2 } 3000
    $d = "Cut with no selection=$cut0 (0 = disabled); after Home Cut/Copy/Rename/Delete enabled=$on; Copy click -> Paste enabled=$paste; Paste click -> count $(Get-Count $script:main) (want 2)"
    if ($cut0 -eq 0 -and $on -and $paste -and $copied) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh; Restore-Clipboard $clip; Remove-Item $dir -Recurse -Force -ErrorAction SilentlyContinue }
}

Run-Check 'home-page' {
  try {
    if (-not (Launch-Fresh $HomeStart)) { return @('FAIL', 'no main window within 5 s') }
    $script:homePage = [IntPtr]::Zero
    $shown = Wait-Until { $script:homePage = [W]::FindWindowEx($script:main, [IntPtr]::Zero, 'FileboxHome', [NullString]::Value); $script:homePage -ne [IntPtr]::Zero -and [W]::IsWindowVisible($script:homePage) } 4000
    if (-not $shown) { return @('FAIL', "FileboxHome present=$($script:homePage -ne [IntPtr]::Zero), not visible after 4 s") }
    # WM_APP+0x52: tiles << 16 | rows.
    $n = [int64][W]::SendMessage($script:homePage, 0x8052, [IntPtr]::Zero, [IntPtr]::Zero)
    $tiles = $n -shr 16; $rows = $n -band 0xFFFF
    $listHidden = -not [W]::IsWindowVisible((Get-List $script:main))
    $sb = Get-Sidebar
    $i = Find-Row $sb 'C:\' 5000
    if ($i -lt 0) { return @('FAIL', "tiles=$tiles rows=$rows; no C:\ sidebar row") }
    $null = Click-Row $sb $i
    $back = Wait-Until { -not [W]::IsWindowVisible($script:homePage) -and [W]::IsWindowVisible((Get-List $script:main)) -and (Get-Count $script:main) -gt 0 } 4000
    $d = "FileboxHome visible with tiles=$tiles rows=$rows, ListView hidden=$listHidden; C:\ row -> list back, FileboxHome hidden=$back"
    if ($tiles -gt 0 -and $rows -ge 0 -and $listHidden -and $back) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh }
}

Run-Check 'view-menu' {
  try {
    if (-not (Launch-Fresh 'C:\Windows')) { return @('FAIL', 'no main window within 5 s') }
    Wait-Until { (Get-Count $script:main) -ge 1 } 3000 | Out-Null
    $bar = Get-CmdBar
    if ($bar -eq [IntPtr]::Zero) { return @('FAIL', 'no command bar') }
    Click-Button $bar 48
    $script:menu = [IntPtr]::Zero
    $open = Wait-Until { $script:menu = [W]::FindOfProcess([uint32]$script:cur.Id, '#32768'); $script:menu -ne [IntPtr]::Zero -and [W]::IsWindowVisible($script:menu) } 2000
    if (-not $open) { return @('FAIL', 'View click showed no popup menu') }
    $null = [W]::PostMessage($script:menu, 0x100, [IntPtr]0x1B, [IntPtr]::Zero)
    $closed = Wait-Until { $m = [W]::FindOfProcess([uint32]$script:cur.Id, '#32768'); $m -eq [IntPtr]::Zero -or -not [W]::IsWindowVisible($m) } 2000
    $alive = -not $script:cur.HasExited
    $d = "View click -> popup menu; Escape closed it=$closed; alive=$alive"
    if ($closed -and $alive) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh }
}

# Home's own hooks: WM_APP+0x53 selects the entry named by FileboxHome's window text (display or parsing name) and
# answers its position (-1 none); WM_APP+0x54 answers a rect packed as four int16 (left, top, right, bottom).
function Get-HomePage { [W]::FindWindowEx($script:main, [IntPtr]::Zero, 'FileboxHome', [NullString]::Value) }
function Select-HomeNamed($hp, $name) { $null = [W]::SendText($hp, 0x000C, [IntPtr]::Zero, $name); [int][W]::SendMessage($hp, 0x8053, [IntPtr]::Zero, [IntPtr]::Zero) }
function Get-HomeRect($hp, $i) {
  $v = [int64][W]::SendMessage($hp, 0x8054, [IntPtr]$i, [IntPtr]::Zero)
  if ($v -le 0) { return $v }
  $w = { param($k) $x = ($v -shr (16 * $k)) -band 0xFFFF; if ($x -ge 0x8000) { $x - 0x10000 } else { $x } }
  @{ L = (& $w 0); T = (& $w 1); R = (& $w 2); B = (& $w 3) }
}

Run-Check 'home-open' {
  # A recent file Home lists, opened with Enter. Its extension is registered for this check only (HKCU) with an open
  # command that writes a marker, so nothing visible opens. Under the real %LOCALAPPDATA% (the run's scratch one is
  # in %TEMP%): Recent ignores %TEMP%.
  if (-not $UserState) { return @('SKIP', "changes this user's Recent list and HKCU file classes; run with -UserState") }
  $dir = Join-Path $RealLocalAppData 'filebox-smoke'
  New-Item -ItemType Directory -Path $dir -Force | Out-Null
  $file = Join-Path $dir "home-open-$PID.fbsmoke"; $marker = Join-Path $dir "home-open-$PID.opened"
  Set-Content -Path $file -Value 'x'; Remove-Item $marker -ErrorAction SilentlyContinue
  $cls = 'HKCU:\Software\Classes'
  New-Item -Path "$cls\.fbsmoke" -Value 'filebox.smokefile' -Force | Out-Null
  New-Item -Path "$cls\filebox.smokefile\shell\open\command" -Value ('cmd.exe /c type nul > "' + $marker + '"') -Force | Out-Null
  $recent = Join-Path ([Environment]::GetFolderPath('Recent')) ("home-open-$PID.fbsmoke.lnk")
  try {
    [W]::SHAddToRecentDocs(3, $file)  # SHARD_PATHW
    if (-not (Launch-Fresh $HomeStart)) { return @('FAIL', 'no main window within 5 s') }
    $hp = [IntPtr]::Zero
    $null = Wait-Until { $script:hp = Get-HomePage; $script:hp -ne [IntPtr]::Zero -and [W]::IsWindowVisible($script:hp) } 4000
    $hp = $script:hp
    if ($hp -eq [IntPtr]::Zero) { return @('FAIL', 'no FileboxHome') }
    $script:at = -1
    $null = Wait-Until { $script:at = Select-HomeNamed $hp $file; $script:at -ge 0 } 5000
    if ($script:at -lt 0) { return @('FAIL', "Home does not list the recent file $file after 5 s") }
    $null = [W]::PostMessage($hp, 0x100, [IntPtr]0x0D, [IntPtr]::Zero)
    $opened = Wait-Until { Test-Path $marker } 5000
    $d = "recent $file is Home entry $($script:at); Enter opened it with its registered app=$opened"
    if ($opened) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally {
    Remove-Fresh
    # Off Home's list (its own "remove" verb), then the shortcut, the association and the files.
    try { foreach ($it in (New-Object -ComObject Shell.Application).NameSpace('shell:::{F874310E-B6B7-47DC-BC84-B9E6B38F5903}').Items()) { if ($it.Path -eq $file) { $it.InvokeVerb('remove') } } } catch {}
    # Windows also adds the file's folder to Recent.
    Remove-Item $recent, (Join-Path ([Environment]::GetFolderPath('Recent')) 'filebox-smoke.lnk') -ErrorAction SilentlyContinue
    Remove-Item "$cls\.fbsmoke", "$cls\filebox.smokefile" -Recurse -Force -ErrorAction SilentlyContinue
    Remove-Item $file, $marker -ErrorAction SilentlyContinue
    if (-not (Get-ChildItem $dir -Force)) { Remove-Item $dir -ErrorAction SilentlyContinue }
  }
}

Run-Check 'remove-bookmark' {
  $dir = Join-Path $env:TEMP "filebox-smoke-bookmark-$PID"
  New-Item -ItemType Directory -Path $dir -Force | Out-Null
  try {
    # A scratch profile with one bookmark, removed through the sidebar's popup.
    $script:fake = Join-Path $env:TEMP "filebox-smoke-appdata-$PID"
    Remove-Item $script:fake -Recurse -Force -ErrorAction SilentlyContinue
    New-Item -ItemType Directory -Path (Join-Path $script:fake 'filebox') -Force | Out-Null
    $ini = Join-Path $script:fake 'filebox\settings.ini'
    Set-Content -Path $ini -Value "[general]`r`nprofile=default`r`nlanguage=en`r`n[profile default]`r`nbookmark.Repo=$dir`r`n"
    $appdata = $env:APPDATA
    try { $env:APPDATA = $script:fake; $up = Launch 'C:\Windows' } finally { $env:APPDATA = $appdata }
    if (-not $up) { return @('FAIL', 'no main window within 5 s') }
    $sb = Get-Sidebar
    $i = Find-Row $sb $dir 5000
    if ($i -lt 0) { return @('FAIL', "no sidebar row for the bookmark $dir") }
    $null = Click-Row $sb $i -Right
    $script:menu = [IntPtr]::Zero
    $null = Wait-Until { $script:menu = [W]::FindOfProcess([uint32]$script:cur.Id, '#32768'); $script:menu -ne [IntPtr]::Zero } 6000
    if ($script:menu -eq [IntPtr]::Zero) { return @('FAIL', "right-click on row $i showed no popup menu") }
    foreach ($k in 1..4) { $null = [W]::PostMessage($script:menu, 0x100, [IntPtr]0x28, [IntPtr]::Zero) }
    $null = [W]::PostMessage($script:menu, 0x100, [IntPtr]0x0D, [IntPtr]::Zero)
    $rowGone = Wait-Until { (Get-RowTargets $sb) -notcontains $dir } 3000
    $lineGone = -not (Select-String -Path $ini -Pattern '^bookmark\.Repo=' -Quiet)
    $d = "bookmark row $i; Remove bookmark -> row gone=$rowGone, settings.ini line gone=$lineGone"
    if ($rowGone -and $lineGone) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh; Remove-Item $dir -Recurse -Force -ErrorAction SilentlyContinue }
}

# The list's Name texts, and the selected rows' indices (LVM_GETNEXTITEM, LVNI_SELECTED).
function Get-RowNames($list) { $n = [int][W]::SendMessage($list, 0x1004, [IntPtr]::Zero, [IntPtr]::Zero); , @(for ($i = 0; $i -lt $n; $i++) { [W]::ItemText($list, $i) }) }
function Get-SelectedRows($list) { $out = @(); $i = -1; while (($i = [int][W]::SendMessage($list, 0x100C, [IntPtr]$i, [IntPtr]2)) -ge 0) { $out += $i }; , $out }
# Selects exactly the rows named in $names, the focus on the one named $focus.
function Select-Rows($list, $names, $focus) {
  [W]::SetItemState($list, -1, 0, 3)
  $rows = Get-RowNames $list
  for ($i = 0; $i -lt $rows.Count; $i++) { if ($names -contains $rows[$i]) { [W]::SetItemState($list, $i, $(if ($rows[$i] -eq $focus) { 3 } else { 2 }), 3) } }
}
# F2 (CMD_RENAME) on the focused row, $text into its label edit (WM_SETTEXT) and $key posted to it (Enter 0x0D,
# Esc 0x1B, Tab 0x09; none: left open); the edit, or zero when none opened within 3 s.
function Rename-Focused($list, $text, $key) {
  $null = Send-Command 45
  $script:edit = [IntPtr]::Zero
  $null = Wait-Until { $script:edit = [W]::SendMessage($list, 0x1018, [IntPtr]::Zero, [IntPtr]::Zero); $script:edit -ne [IntPtr]::Zero } 3000
  if ($script:edit -ne [IntPtr]::Zero -and $null -ne $text) { $null = [W]::SendText($script:edit, 0x0C, [IntPtr]::Zero, $text) }
  if ($script:edit -ne [IntPtr]::Zero -and $key) { $null = [W]::PostMessage($script:edit, 0x100, [IntPtr]$key, [IntPtr]::Zero) }
  $script:edit
}
# Name -> content of every file in $dir (one renamed away while it is read is left out: the callers wait and retry).
function Get-Contents($dir) { $h = @{}; foreach ($f in Get-ChildItem -LiteralPath $dir -File -Force) { try { $h[$f.Name] = [IO.File]::ReadAllText($f.FullName) } catch {} }; $h }
function Show-Contents($h) { (@($h.Keys | Sort-Object | ForEach-Object { if ($_ -eq $h[$_]) { $_ } else { "$_<$($h[$_])>" } }) -join ', ') }
function Test-Contents($h, $want) { $h.Count -eq $want.Count -and @($want.Keys | Where-Object { $h[$_] -cne $want[$_] }).Count -eq 0 }

# Find duplicates (More's command 87) below a scratch tree: two sets (3 and 2 copies) and nothing else from a file of
# the same size with other contents, a hard-link pair and a pair of empty files. Select all but one in each set (88)
# selects every row but the first by path of each; F5 finds the same sets again, not a name search; Back returns to the
# folder and Forward brings the sets back as they were; the session keeps the folder, searches.txt gains nothing.
Run-Check 'duplicates' {
  $dir = Join-Path $env:TEMP "filebox-smoke-dups-$PID"
  Remove-Item $dir -Recurse -Force -ErrorAction SilentlyContinue
  New-Item -ItemType Directory -Path (Join-Path $dir 'sub') -Force | Out-Null
  $w = { param($p, $t) [IO.File]::WriteAllText((Join-Path $dir $p), $t) }
  & $w 'a1.txt' 'alpha alpha'; & $w 'a3.txt' 'alpha alpha'; & $w 'sub\a2.txt' 'alpha alpha'
  & $w 'b1.txt' 'bravo-bravo-bravo'; & $w 'sub\b2.txt' 'bravo-bravo-bravo'
  & $w 'c.txt' 'alpha alphb'
  & $w 'link1.txt' 'linked file'; New-Item -ItemType HardLink -Path (Join-Path $dir 'link2.txt') -Target (Join-Path $dir 'link1.txt') | Out-Null
  & $w 'e1.txt' ''; & $w 'e2.txt' ''
  try {
    if (-not (Launch-Fresh $dir)) { return @('FAIL', 'no main window within 5 s') }
    $list = Get-List $script:main
    if (-not (Wait-Until { (Get-Count $script:main) -eq 9 } 5000)) { return @('FAIL', "folder count=$(Get-Count $script:main)") }
    $folderTitle = Get-Title $script:main
    $bare = { param($n) $n -replace '\.txt$', '' }
    $sets = {
      $null = Wait-Until { (Get-Status) -match 'can be freed' } 15000
      @{ names = (@(Get-RowNames $list | ForEach-Object { & $bare $_ }) -join ','); groups = [int][W]::SendMessage($list, 0x1098, [IntPtr]::Zero, [IntPtr]::Zero); title = Get-Title $script:main; status = Get-Status }
    }
    $null = Send-Command 87
    $first = & $sets
    $want = 'a1,a3,a2,b1,b2'
    $null = Send-Command 88; Start-Sleep -Milliseconds 300
    $picked = (Get-SelectedRows $list) -join ','
    $null = Send-Command 4; Start-Sleep -Milliseconds 300
    $again = & $sets
    $null = Send-Command 1
    $back = Wait-Until { (Get-Title $script:main) -eq $folderTitle -and (Get-Count $script:main) -eq 9 } 5000
    $null = Send-Command 2; Start-Sleep -Milliseconds 500
    $fwd = & $sets
    $null = [W]::PostMessage($script:main, 0x10, [IntPtr]::Zero, [IntPtr]::Zero)
    $null = Wait-Until { $script:cur.HasExited } 5000
    $session = Get-Content (Join-Path $script:fake 'filebox\session.txt') -ErrorAction SilentlyContinue
    $kept = Get-Content (Join-Path $script:fake 'filebox\searches.txt') -ErrorAction SilentlyContinue
    $inSession = [bool]($session | Where-Object { $_ -like "*$dir" })
    $d = "rows '$($first.names)' in $($first.groups) groups, title '$($first.title)', status '$($first.status)'; all but one selected rows [$picked]; F5 rows '$($again.names)' title '$($again.title)'; Back to '$folderTitle'=$back; Forward rows '$($fwd.names)' status '$($fwd.status)'; session has the folder=$inSession; searches.txt '$($kept -join '|')'"
    $ok = $first.names -eq $want -and $first.groups -eq 2 -and $first.title.StartsWith('Duplicates') -and $first.status -match '2 sets of duplicates, 5 files' -and
      $picked -eq '1,2,4' -and $again.names -eq $want -and $again.title -eq $first.title -and $back -and
      $fwd.names -eq $want -and $fwd.groups -eq 2 -and $fwd.status -notmatch 'stopped' -and $inSession -and -not $kept
    if ($ok) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh; Remove-Item $dir -Recurse -Force -ErrorAction SilentlyContinue }
}

Run-Check 'multi-rename' {
  # Seven files, each holding its own name. Four are selected and renamed through the label edit of b.jpg: each takes
  # 'new (n)' and keeps its extension, b.jpg first, then the others in list order; 'new (2).txt' is not selected,
  # so its number is skipped and it keeps its content. One Ctrl+Z puts all four names back. Then '..\x.jpg' typed the
  # same way gets the shell's refusal for the edited file alone, and nothing moves, here or in the parent folder.
  $root = Join-Path $env:TEMP "filebox-smoke-rename-$PID"
  $dir = Join-Path $root 'files'
  Remove-Item $root -Recurse -Force -ErrorAction SilentlyContinue
  New-Item -ItemType Directory -Path $dir -Force | Out-Null
  $files = 'a.txt', 'b.jpg', 'c.md', 'd.log', 'e.csv', 'f.ini', 'new (2).txt'
  foreach ($f in $files) { [IO.File]::WriteAllText((Join-Path $dir $f), $f) }
  $before = @{}; foreach ($f in $files) { $before[$f] = $f }
  $want = @{ 'new (1).jpg' = 'b.jpg'; 'new (3).txt' = 'a.txt'; 'new (4).md' = 'c.md'; 'new (5).log' = 'd.log'; 'e.csv' = 'e.csv'; 'f.ini' = 'f.ini'; 'new (2).txt' = 'new (2).txt' }
  try {
    if (-not (Launch-Fresh $dir)) { return @('FAIL', 'no main window within 5 s') }
    $list = Get-List $script:main
    if (-not (Wait-Until { (Get-Count $script:main) -eq $files.Count } 4000)) { return @('FAIL', "count=$(Get-Count $script:main), want $($files.Count)") }
    Select-Rows $list @('a.txt', 'b.jpg', 'c.md', 'd.log') 'b.jpg'
    $sel = (Get-SelectedRows $list).Count
    # The edited file's own extension typed back, as a user keeps it.
    if ((Rename-Focused $list 'new.jpg' 0x0D) -eq [IntPtr]::Zero) { return @('FAIL', "F2 with $sel rows selected opened no label edit") }
    $renamed = Wait-Until { Test-Contents (Get-Contents $dir) $want } 5000
    $after = Get-Contents $dir
    if (-not $renamed) { return @('FAIL', "$sel selected, typed 'new.jpg' on b.jpg + Enter: files now $(Show-Contents $after)") }
    # The rows show the new names (after the refresh) and the four stay selected.
    $newNames = 'new (1).jpg', 'new (3).txt', 'new (4).md', 'new (5).log'
    $rows = Wait-Until { $r = Get-RowNames $list; $s = @(Get-SelectedRows $list | ForEach-Object { $r[$_] }); $s.Count -eq 4 -and @($newNames | Where-Object { $s -notcontains $_ }).Count -eq 0 } 3000
    $null = Send-Command 63
    $undone = Wait-Until { Test-Contents (Get-Contents $dir) $before } 5000
    $d = "$sel selected, 'new.jpg' + Enter -> $(Show-Contents $after); rows show and keep selected the new names=$rows; one Ctrl+Z -> $(Show-Contents (Get-Contents $dir))"
    if (-not ($rows -and $undone)) { return @('FAIL', $d) }
    $null = Wait-Until { (Get-RowNames $list) -contains 'b.jpg' } 3000
    Select-Rows $list @('a.txt', 'b.jpg', 'c.md', 'd.log') 'b.jpg'
    $null = Rename-Focused $list '..\x.jpg' 0x0D
    # The refusal is a task dialog of this process: TDM_CLICK_BUTTON IDOK closes it.
    $script:dlg = [IntPtr]::Zero
    $refused = Wait-Until { $script:dlg = [W]::VisibleOfProcess([uint32]$script:cur.Id, '#32770'); $script:dlg -ne [IntPtr]::Zero } 5000
    if ($refused) { $null = [W]::PostMessage($script:dlg, 0x466, [IntPtr]1, [IntPtr]::Zero); $null = Wait-Until { [W]::VisibleOfProcess([uint32]$script:cur.Id, '#32770') -eq [IntPtr]::Zero } 3000 }
    Start-Sleep -Milliseconds 500
    $kept = Test-Contents (Get-Contents $dir) $before
    $parent = @(Get-ChildItem -LiteralPath $root -Force | ForEach-Object Name)
    $d += "; '..\x.jpg' + Enter -> refusal dialog=$refused, files $(Show-Contents (Get-Contents $dir)), parent holds $($parent -join ', ')"
    if (-not ($kept -and $refused -and $parent.Count -eq 1)) { return @('FAIL', $d) }
    # Tab commits the four, and the next row's edit it opens is for that row alone, though comctl32 narrows the
    # selection only after it opened: the second name typed there goes to one file.
    Select-Rows $list @('a.txt', 'b.jpg', 'c.md', 'd.log') 'b.jpg'
    $first = Rename-Focused $list 'tab.jpg' 0x09
    $script:next = [IntPtr]::Zero
    $opened = Wait-Until { $script:next = [W]::SendMessage($list, 0x1018, [IntPtr]::Zero, [IntPtr]::Zero); $script:next -ne [IntPtr]::Zero -and $script:next -ne $first } 5000
    if ($opened) { $null = [W]::SendText($script:next, 0x0C, [IntPtr]::Zero, 'second.md'); $null = [W]::PostMessage($script:next, 0x100, [IntPtr]0x0D, [IntPtr]::Zero) }
    $one = Wait-Until { $c = Get-Contents $dir; @($c.Keys -like 'second*').Count -ge 1 } 5000
    Start-Sleep -Milliseconds 1000
    $c = Get-Contents $dir
    $tabbed = @($c.Keys -like 'tab (*').Count
    $d += "; 4 selected, 'tab.jpg' + Tab, next edit opened=$opened, 'second.md' + Enter -> $(Show-Contents $c)"
    if ($one -and @($c.Keys -like 'second*').Count -eq 1 -and $tabbed -eq 3 -and $c.Count -eq $files.Count) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh; Remove-Item $root -Recurse -Force -ErrorAction SilentlyContinue }
}

# The process's popup menu once it shows (a visible #32768), or zero after $ms; and Esc to close it.
function Wait-Menu($ms) { $script:menu = [IntPtr]::Zero; $null = Wait-Until { $script:menu = [W]::VisibleOfProcess([uint32]$script:cur.Id, '#32768'); $script:menu -ne [IntPtr]::Zero } $ms; $script:menu }
function Close-Menu { $null = [W]::PostMessage($script:menu, 0x100, [IntPtr]0x1B, [IntPtr]::Zero); $null = Wait-Until { [W]::VisibleOfProcess([uint32]$script:cur.Id, '#32768') -eq [IntPtr]::Zero } 2000 }

Run-Check 'sidebar-scroll-bar' {
  # Rows that do not fit get a scroll bar as the list has, gone when they fit. With the bar shown and scrolled, a
  # click lands on the row drawn there (the row tops the clicks use come from the same scroll).
  if (-not ('FileboxSmoke.Move' -as [type])) { Add-Type -Namespace FileboxSmoke -Name Move -MemberDefinition '[DllImport("user32.dll")] public static extern bool MoveWindow(IntPtr h, int x, int y, int w, int hh, bool repaint);' }
  try {
    if (-not (Launch-Fresh $env:TEMP)) { return @('FAIL', 'no main window within 5 s') }
    $sb = Get-Sidebar
    $null = Wait-Until { (Get-RowTargets $sb).Count -ge 6 } 5000
    $targets = Get-RowTargets $sb
    $bar = { $c = New-Object W+RECT; $w = New-Object W+RECT; $null = [W]::GetClientRect($sb, [ref]$c); $null = [W]::GetWindowRect($sb, [ref]$w); ($w.R - $w.L) - ($c.R - $c.L) }
    $null = [FileboxSmoke.Move]::MoveWindow($script:main, 20, 10, 900, 330, $true); Start-Sleep -Milliseconds 600
    $small = & $bar
    $top0 = [int][W]::SendMessage($sb, 0x8040, [IntPtr]0, [IntPtr]::Zero)
    $null = [W]::SendMessage($sb, 0x115, [IntPtr]3, [IntPtr]::Zero)  # WM_VSCROLL SB_PAGEDOWN
    $moved = [int][W]::SendMessage($sb, 0x8040, [IntPtr]0, [IntPtr]::Zero)
    # The first row fully shown now, clicked: its place opens.
    $c = New-Object W+RECT; $null = [W]::GetClientRect($sb, [ref]$c)
    $pick = -1; for ($i = 0; $i -lt $targets.Count; $i++) { $t = [int][W]::SendMessage($sb, 0x8040, [IntPtr]$i, [IntPtr]::Zero); if ($t -ge 0 -and $t + 30 -lt $c.B -and $targets[$i] -match '^[A-Za-z]:\\|^\\\\') { $pick = $i; break } }
    $went = $false
    if ($pick -ge 0) {
      $null = Click-Row $sb $pick
      $want = (New-Object -ComObject Shell.Application).NameSpace($targets[$pick]).Self.Name
      $went = $want -and (Wait-Until { (Get-Title $script:main) -eq $want } 5000)
    }
    $null = [FileboxSmoke.Move]::MoveWindow($script:main, 20, 10, 900, 2000, $true); Start-Sleep -Milliseconds 600
    # Measuring only the last row after scrolling can falsely say that
    # every row fits. Query the native scroll range and page instead.
    $si = New-Object W+SCROLLINFO
    $si.cbSize = [Runtime.InteropServices.Marshal]::SizeOf($si)
    $si.fMask = 7 # SIF_RANGE | SIF_PAGE | SIF_POS
    $hasInfo = [W]::GetScrollInfo($sb, 1, [ref]$si) # SB_VERT
    $tall = & $bar
    $fits = if ($hasInfo) { $si.nPage -ge ($si.nMax - $si.nMin + 1) } else { $tall -eq 0 }
    $atTop = [int][W]::SendMessage($sb, 0x8040, [IntPtr]0, [IntPtr]::Zero) -eq $top0
    $d = "rows=$($targets.Count); 330 px high: bar width=$small, page down moved row 0 from $top0 to $moved, click on row $pick '$(if ($pick -ge 0) { $targets[$pick] })' opened=$went title '$(Get-Title $script:main)'; tall: native range=$($si.nMin)..$($si.nMax) page=$($si.nPage) rows fit=$fits at top=$atTop bar width=$tall"
    if ($small -gt 0 -and $moved -lt $top0 -and $pick -ge 0 -and $went -and ($hasInfo -or $tall -eq 0) -and (-not $fits -or ($tall -eq 0 -and $atTop))) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh }
}

Run-Check 'sidebar-dead-bookmark' {
  # Bookmarks to shares that do not answer, to a folder that is gone and to a file keep their rows, and the other rows
  # show at once: two dead shares do not add up, and rebuilding the rows does not start a thread per dead share each time.
  $dir = Join-Path $env:TEMP "filebox-smoke-deadmark-$PID"
  New-Item -ItemType Directory -Path $dir -Force | Out-Null
  $file = Join-Path $dir 'note.txt'; [IO.File]::WriteAllText($file, 'x')
  $gone = Join-Path $dir 'gone'
  $marks = [ordered]@{ Dead1 = '\\10.255.255.1\x'; Dead2 = '\\10.255.255.2\y'; Gone = $gone; Note = $file; Here = $dir }
  try {
    $script:fake = Join-Path $env:TEMP "filebox-smoke-appdata-$PID"
    New-Profile $script:fake
    $ini = "[general]`r`nprofile=default`r`nlanguage=en`r`n[profile default]`r`n" + (($marks.GetEnumerator() | ForEach-Object { "bookmark.$($_.Key)=$($_.Value)" }) -join "`r`n") + "`r`n"
    Set-Content -Path (Join-Path $script:fake 'filebox\settings.ini') -Value $ini
    $appdata = $env:APPDATA
    $t0 = [Diagnostics.Stopwatch]::StartNew()
    try { $env:APPDATA = $script:fake; $up = Launch $dir } finally { $env:APPDATA = $appdata }
    if (-not $up) { return @('FAIL', 'no main window within 5 s') }
    $sb = Get-Sidebar
    $null = Wait-Until { [int][W]::SendMessage($sb, 0x8041, [IntPtr]0, [IntPtr]::Zero) -ge 0 } 60000; $first = $t0.ElapsedMilliseconds
    $null = Wait-Until { $t = Get-RowTargets $sb; $t.Count -gt 0 -and $t[-1] -like '::{*}' -and ($t -contains $marks.Dead1) } 60000; $all = $t0.ElapsedMilliseconds
    $targets = Get-RowTargets $sb
    $missing = @($marks.Values | Where-Object { $targets -notcontains $_ -and $_ -ne $dir })
    $here = $targets -contains $dir
    $before = (Get-Process -Id $script:cur.Id).Threads.Count
    for ($i = 0; $i -lt 10; $i++) { $null = [W]::PostMessage($script:main, 0x8011, [IntPtr]::Zero, [IntPtr]::Zero); Start-Sleep -Milliseconds 300 }
    Start-Sleep -Milliseconds 500
    $after = (Get-Process -Id $script:cur.Id).Threads.Count
    $d = "first rows after $first ms, all rows after $all ms; missing bookmark rows: [$($missing -join ', ')]; live one listed=$here; threads $before before 10 rebuilds, $after after"
    if ($all -lt 3000 -and $missing.Count -eq 0 -and $here -and $after -le $before + 3) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh; Remove-Item $dir -Recurse -Force -ErrorAction SilentlyContinue }
}

Run-Check 'sidebar-menu' {
  # A right-click on the C: and This PC rows: Open, Open in new tab and Open in new window first, then the shell's
  # own menu for the item (read from the HMENU, in the shell's language) without its Open, and with its Properties.
  # Open in new tab on C: adds a background tab there.
  $pc = '::{20D04FE0-3AEA-1069-A2D8-08002B30309D}'
  $sh = New-Object -ComObject Shell.Application
  try {
    if (-not (Launch-Fresh 'C:\Windows')) { return @('FAIL', 'no main window within 5 s') }
    $sb = Get-Sidebar
    $seen = @()
    foreach ($t in 'C:\', $pc) {
      $i = Find-Row $sb $t 5000
      if ($i -lt 0) { return @('FAIL', "no sidebar row for $t") }
      $null = Click-Row $sb $i -Right
      if ((Wait-Menu 5000) -eq [IntPtr]::Zero) { return @('FAIL', "right-click on the $t row showed no popup menu") }
      $e = @([W]::MenuEntries($script:menu))
      Close-Menu
      # The shell's verbs for the item as Explorer names them: Open first, Properties last.
      $verbs = @($sh.NameSpace($(if ($t -eq $pc) { 'shell:MyComputerFolder' } else { $t })).Self.Verbs() | ForEach-Object { $_.Name.Replace('&', '') } | Where-Object { $_ })
      $shell = @($e | Select-Object -Skip 4 | Where-Object { $_ -ne '-' } | ForEach-Object { $_.TrimStart('*') })
      $ours = ($e[0..3] -join '|') -eq 'Open|Open in new tab|Open in new window|-'
      $ok = $ours -and $shell.Count -gt 0 -and $shell -notcontains $verbs[0] -and $shell -contains $verbs[-1]
      $seen += "$t [$($e -join ' | ')] ours first=$ours, shell Open '$($verbs[0])' absent=$($shell -notcontains $verbs[0]), Properties '$($verbs[-1])' present=$($shell -contains $verbs[-1])"
      if (-not $ok) { return @('FAIL', ($seen -join '; ')) }
    }
    # Open in new tab: the second entry, highlighted before Enter; the window stays on C:\Windows until Ctrl+Tab.
    $orig = Get-Title $script:main
    $want = $sh.NameSpace('C:\').Self.Name
    $i = Find-Row $sb 'C:\' 1000
    $null = Click-Row $sb $i -Right
    if ((Wait-Menu 5000) -eq [IntPtr]::Zero) { return @('FAIL', 'second right-click on the C:\ row showed no popup menu') }
    # Down until it is highlighted, one key at a time (a key posted as the menu opens can be lost).
    $script:hl = ''
    foreach ($k in 1..4) {
      if ($script:hl -eq '*Open in new tab') { break }
      $was = $script:hl
      $null = [W]::PostMessage($script:menu, 0x100, [IntPtr]0x28, [IntPtr]::Zero)
      $null = Wait-Until { $script:hl = (@([W]::MenuEntries($script:menu)) -like '[*]*') -join ','; $script:hl -ne $was } 1000
    }
    if ($script:hl -ne '*Open in new tab') { Close-Menu; return @('FAIL', "Down keys highlighted '$($script:hl)', not Open in new tab") }
    $null = [W]::PostMessage($script:menu, 0x100, [IntPtr]0x0D, [IntPtr]::Zero)
    Start-Sleep -Milliseconds 800
    $stayed = (Get-Title $script:main) -eq $orig
    $null = Send-Command 12
    $tab = Wait-Until { (Get-Title $script:main) -eq "$want" } 3000
    $d = "$($seen -join '; '); Open in new tab: stayed on '$orig'=$stayed, Ctrl+Tab -> '$(Get-Title $script:main)' (want '$want')=$tab"
    if ($stayed -and $tab) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh }
}

Run-Check 'share' {
  $dir = Join-Path $env:TEMP "filebox-smoke-share-$PID"
  New-Item -ItemType Directory -Path $dir -Force | Out-Null
  $file = Join-Path $dir 'share-me.txt'; Set-Content -Path $file -Value 'x'
  $sheet = [IntPtr]::Zero
  try {
    if (-not (Launch-FreshArgs "--select `"$file`"")) { return @('FAIL', 'no main window within 5 s') }
    $bar = Get-CmdBar
    $off = Get-ButtonState $bar 49
    $on = Wait-Until { ((Get-ButtonState $bar 49) -band 1) -eq 1 } 4000
    if (-not $on) { return @('FAIL', "Share state=$(Get-ButtonState $bar 49) with $file selected") }
    # The share sheet only opens over the foreground window.
    if (-not (Set-Foreground $script:main)) { return @('SKIP', 'could not activate') }
    # The sheet is a top-level window created by the click that takes the foreground (owned by the shell; its title
    # is localized, e.g. "Compartir"). Windows that existed before do not count.
    $before = @{}; $null = [W]::EnumWindows({ param($h, $l) $before[[int64]$h] = 1; $true }, [IntPtr]::Zero)
    Click-Button $bar 49
    $script:sheet = [IntPtr]::Zero
    $null = Wait-Until { $f = [W]::GetForegroundWindow(); if ($f -ne $script:main -and -not $before.ContainsKey([int64]$f) -and -not [W]::Cloaked($f)) { $script:sheet = $f }; $script:sheet -ne [IntPtr]::Zero } 4000
    $sheet = $script:sheet
    if ($sheet -eq [IntPtr]::Zero) {
      if ($before.ContainsKey([int64][W]::GetForegroundWindow())) { return @('SKIP', 'focus moved to another window during the check') }
      return @('FAIL', 'Share click: no new window came to the foreground within 4 s')
    }
    $cls = New-Object System.Text.StringBuilder 128; $null = [W]::GetClassName($sheet, $cls, 128)
    [uint32]$spid = 0; $null = [W]::GetWindowThreadProcessId($sheet, [ref]$spid)
    $sproc = (Get-Process -Id $spid -ErrorAction SilentlyContinue).ProcessName
    $title = "$(Get-Title $sheet)' class $cls of $sproc"
    # Only the sheet is closed: a window filebox owns (GW_OWNER), one of its process, or the share host's
    # (SharePickerUI lives in ShellExperienceHost; on Windows Server it is a frame window of Explorer made by this
    # click). Any other new window is left as it is.
    $serverSheet = $sproc -eq 'explorer' -and "$cls" -eq 'ApplicationFrameWindow'
    if ([W]::GetWindow($sheet, 4) -ne $script:main -and $spid -ne $script:cur.Id -and $sproc -ne 'ShellExperienceHost' -and -not $serverSheet) {
      $sheet = [IntPtr]::Zero
      return @('SKIP', "Share click: the new foreground window '$title' is not filebox's or the share host's; left open")
    }
    # WM_CLOSE to that one window (the sheet this click opened), not a key to whatever is in front.
    $null = [W]::PostMessage($sheet, 0x10, [IntPtr]::Zero, [IntPtr]::Zero)
    $closed = Wait-Until { [W]::GetForegroundWindow() -ne $sheet } 2000
    @('PASS', "Share enabled with a file selected; click -> share sheet '$title' in the foreground; WM_CLOSE closed it=$closed")
  } finally {
    if ($sheet -ne [IntPtr]::Zero) { $null = [W]::PostMessage($sheet, 0x10, [IntPtr]::Zero, [IntPtr]::Zero) }
    Remove-Fresh; Remove-Item $dir -Recurse -Force -ErrorAction SilentlyContinue
  }
}

Run-Check 'access-denied' {
  $sv = 'C:\System Volume Information'
  try {
    if (-not (Launch-Fresh $sv)) { return @('FAIL', 'no main window within 5 s') }
    $ok = Wait-Until { (Get-Status) -like 'Access denied:*' } 3000
    $d = "status='$(Get-Status)' count=$(Get-Count $script:main)"
    if ($ok) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh }
}

Run-Check 'crash-recovery' {
  $script:rec = $null
  try {
    $env:FILEBOX_CRASH_AFTER_MS = '1500'
    try { $up = Launch-Fresh 'C:\Windows' } finally { Remove-Item Env:FILEBOX_CRASH_AFTER_MS -ErrorAction SilentlyContinue }
    if (-not $up) { return @('FAIL', 'no main window within 5 s') }
    $first = $script:cur.Id
    # The crash handler relaunches the exe with --recover on the folder it was showing: a child of the crashed pid,
    # from this exe, so a filebox the user runs is never picked (or stopped).
    $null = Wait-Until {
      $p = Get-CimInstance Win32_Process -Filter "ParentProcessId=$first" | Where-Object { $_.ExecutablePath -eq $Exe -and $_.CommandLine -like '*--recover*' } | Select-Object -First 1
      if ($p) { $script:rec = Get-Process -Id $p.ProcessId -ErrorAction SilentlyContinue }
      $null -ne $script:rec
    } 6000
    if (-not $script:rec) { return @('FAIL', "no filebox.exe --recover within 6 s; first exited=$($script:cur.HasExited)") }
    $script:recMain = [IntPtr]::Zero
    $titled = Wait-Until { $script:recMain = [W]::FindOfProcess([uint32]$script:rec.Id, 'FileboxMain'); $script:recMain -ne [IntPtr]::Zero -and (Get-Title $script:recMain) -eq 'Windows' } 4000
    $t = if ($script:recMain -ne [IntPtr]::Zero) { Get-Title $script:recMain } else { '' }
    $d = "crashed pid $first exited=$($script:cur.HasExited); recovery pid $($script:rec.Id) titled '$t'"
    if ($titled) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Stop-App $script:rec; Remove-Fresh }
}

Run-Check 'views-tip' {
  # The info tip of a row follows the rows: resting on row 0 of A (a folder), then opening B (row 0 a text file) with
  # the pointer still there and nudging it inside the row shows B's tip, not A's. The pointer moves (no button, no key)
  # only after 5 s without input, while this run's window is in front and under the point; it is put back after.
  $root = Join-Path $env:TEMP "filebox-smoke-tip-$PID"
  $a = Join-Path $root 'A'; $b = Join-Path $root 'B'
  New-Item -ItemType Directory -Path (Join-Path $a 'afolder'), $b -Force | Out-Null
  [IO.File]::WriteAllText((Join-Path $b 'bfile.txt'), 'x')
  $shell = New-Object -ComObject Shell.Application
  $want = @($shell.NameSpace($a).ParseName('afolder').Type, $shell.NameSpace($b).ParseName('bfile.txt').Type)
  $old = New-Object W+POINT; $null = [W]::GetCursorPos([ref]$old)
  try {
    if (-not (Launch-Fresh $a)) { return @('FAIL', 'no main window within 5 s') }
    $list = Get-List $script:main
    if (-not (Wait-Until { (Get-Count $script:main) -eq 1 } 5000)) { return @('FAIL', 'A did not list') }
    $id = [uint32]$script:cur.Id
    $tt = [W]::SendMessage($list, 0x104E, [IntPtr]::Zero, [IntPtr]::Zero)
    $tip = { if ([W]::IsWindowVisible($tt)) { try { [System.Windows.Automation.AutomationElement]::FromHandle($tt).Current.Name -replace "`r?`n", ' / ' } catch { '?' } } else { '<none>' } }
    $null = Wait-Until { [W]::IdleMs() -ge 5000 } 60000
    if ([W]::IdleMs() -lt 5000) { return @('SKIP', 'the PC is in use: no 5 s without input in 60 s') }
    if (-not (Set-Foreground $script:main)) { return @('SKIP', 'the window could not come to the front') }
    $r = [W]::ItemRect($list, 0); $x = $r.L + 30; $y = [int](($r.T + $r.B) / 2)
    $move = { param($px, $py) if (-not [W]::OwnsForeground($id) -or -not [W]::Ours($id, $px, $py)) { throw 'the window is not in front under the point any more' }; $null = [W]::SetCursorPos($px, $py) }
    & $move ($x - 20) $y; Start-Sleep -Milliseconds 100; & $move $x $y
    $null = Wait-Until { [W]::IsWindowVisible($tt) } 4000; Start-Sleep -Milliseconds 200
    $first = & $tip
    Go-Address $b
    $null = Wait-Until { (Get-Title $script:main) -eq 'B' -and (Get-Count $script:main) -eq 1 } 5000; Start-Sleep -Milliseconds 300
    & $move ($x + 2) $y
    $null = Wait-Until { [W]::IsWindowVisible($tt) } 4000; Start-Sleep -Milliseconds 200
    $second = & $tip
    $d = "A row 0: [$first] (want $($want[0])); B row 0 with the pointer still there: [$second] (want $($want[1]))"
    if ($first -like "*$($want[0])*" -and $second -like "*$($want[1])*" -and $second -notlike "*$($want[0])*") { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { $null = [W]::SetCursorPos($old.X, $old.Y); Remove-Fresh; Remove-Item $root -Recurse -Force -ErrorAction SilentlyContinue }
}

Run-Check 'dnd' {
  $dir = Join-Path $env:TEMP "filebox-smoke-dnd-$PID"
  New-Item -ItemType Directory -Path (Join-Path $dir 'target') -Force | Out-Null
  $file = Join-Path $dir 'drag-me.txt'; $moved = Join-Path $dir 'target\drag-me.txt'
  Set-Content -Path $file -Value 'x'
  $cursor = New-Object W+POINT; $null = [W]::GetCursorPos([ref]$cursor)
  try {
    if (-not (Launch-Fresh $dir)) { return @('FAIL', 'no main window within 5 s') }
    if (-not (Wait-Until { (Get-Count $script:main) -eq 2 } 4000)) { return @('FAIL', "count=$(Get-Count $script:main)") }
    # Real input only on a PC nobody is using: the user's own clicks would fight the drag.
    if ([W]::IdleMs() -lt 5000) { return @('SKIP', "someone used the keyboard or mouse $([W]::IdleMs()) ms ago; no input sent") }
    if (-not (Set-Foreground $script:main)) { return @('SKIP', 'could not activate') }
    # Row rects with LVM_GETITEMRECT through a buffer in the app's process (UI Automation sees no rows in this
    # list). Folders sort first: row 0 is the folder "target", row 1 the file.
    $list = Get-List $script:main
    $dst = [W]::ItemRect($list, 0); $src = [W]::ItemRect($list, 1)
    if ($src.B -le $src.T -or $dst.B -le $dst.T) { return @('FAIL', 'LVM_GETITEMRECT gave no row rects') }
    $x1 = $src.L + 40; $y1 = [int](($src.T + $src.B) / 2); $x2 = $dst.L + 40; $y2 = [int](($dst.T + $dst.B) / 2)
    # The only real input in the script: sent event by event while this process owns the foreground, pressed and
    # released only over its window.
    if (-not [W]::Drag([uint32]$script:cur.Id, $x1, $y1, $x2, $y2, 8, 400)) {
      if ([W]::Stuck) { return @('FAIL', 'DRAG CUT SHORT WITH THE MOUSE BUTTON STILL DOWN: no point of the drag is over filebox any more, so it was not released anywhere; filebox is closed to end the drag, then click once to release the button') }
      return @('SKIP', 'foreground or the window under the cursor left filebox; the drag stopped and, if pressed, was released over filebox')
    }
    $ok = Wait-Until { (Test-Path $moved) -and -not (Test-Path $file) } 3000
    $at = New-Object W+POINT; $null = [W]::GetCursorPos([ref]$at)
    $d = "SendInput drag of drag-me.txt ($x1,$y1) onto the folder row target ($x2,$y2): moved into it=$ok (cursor ended at $($at.X),$($at.Y), selected rows $([int][W]::SendMessage($list, 0x1032, [IntPtr]::Zero, [IntPtr]::Zero)))"
    if ($ok) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally {
    # With the button still down, moving the cursor back would carry the drag to wherever the user's cursor was.
    if (-not [W]::Stuck) { $null = [W]::SetCursorPos($cursor.X, $cursor.Y) }
    Remove-Fresh
    if (Test-Path $moved) { Move-Item $moved $file -Force -ErrorAction SilentlyContinue }
    Remove-Item $dir -Recurse -Force -ErrorAction SilentlyContinue
  }
}

Run-Check 'handoff' {
  # Hand-off latency: from the second process's creation (timed by this script, so process creation is in it) to
  # the running window's title naming the new tab.
  $dir = Join-Path $env:TEMP "filebox-smoke-handoff-$PID"
  New-Item -ItemType Directory -Path $dir -Force | Out-Null
  $second = $null
  try {
    if (-not (Launch 'C:\Windows')) { return @('FAIL', 'no main window within 5 s') }
    Wait-Until { (Get-Count $script:main) -ge 1 } 3000 | Out-Null
    Start-Sleep -Milliseconds 300
    $leaf = Split-Path $dir -Leaf
    $sw = [Diagnostics.Stopwatch]::StartNew()
    $second = Start-Process -FilePath $Exe -ArgumentList ('"{0}"' -f $dir) -PassThru
    $ms = -1
    while ($sw.ElapsedMilliseconds -lt 3000) { if ((Get-Title $script:main) -like "*$leaf*") { $ms = $sw.ElapsedMilliseconds; break } }
    $t = Get-Title $script:main
    $exited = $second.WaitForExit(3000)
    $d = "second launch to new tab title: $ms ms (title '$t'; second exited=$exited)"
    if ($ms -ge 0 -and $ms -lt 300 -and $exited) { @('PASS', $d) } else { @('FAIL', "$d; limit 300 ms") }
  } finally { Stop-App $second; Stop-App $script:cur; Start-Sleep -Milliseconds 200; Remove-Item $dir -Recurse -Force -ErrorAction SilentlyContinue }
}

# Native UIA through Windows' MSAA proxy, read in a child powershell with a time limit: once a process has used the
# managed System.Windows.Automation client (views-tip does), that client's proxies replace Windows' own there, so its
# native UIA calls lose the "3 of 12" annotation, or, after a first call from script, every item (#118).
# One object per child of window $h: Type (ControlType), Pos, Size, Sel, Toggle (ToggleState), Name.
function Get-ManagedKids($h) {
  @(Read-Child $h -Managed | Where-Object { $_ -like '|*' } | ForEach-Object { $_.Substring(1) })
}
# A blocked UI Automation call fails just this check.
function Read-Child([long]$Handle, [switch]$Managed) {
  $helper = Join-Path $PSScriptRoot 'smoke-uia.ps1'
  $argsForChild = '-NoProfile -File "' + $helper + '" -Handle ' + $Handle
  if ($Managed) { $argsForChild += ' -Managed' }
  $si = New-Object Diagnostics.ProcessStartInfo 'powershell', $argsForChild
  $si.UseShellExecute = $false; $si.RedirectStandardOutput = $true; $si.CreateNoWindow = $true
  if ($Managed) { $si.StandardOutputEncoding = [Text.Encoding]::UTF8 }
  $p = [Diagnostics.Process]::Start($si); $out = $p.StandardOutput.ReadToEndAsync()
  if (-not $p.WaitForExit(30000)) { try { $p.Kill() } catch {}; throw 'no UI Automation answer within 30 s' }
  if ($p.ExitCode -ne 0) { throw 'UI Automation helper failed' }
  $out.Result -split "`r?`n"
}
function Get-UiaKids($h) {
  @(Read-Child $h | Where-Object { $_ -match '^\d+\|' } | ForEach-Object {
    $f = $_ -split '\|', 6; [pscustomobject]@{ Type = [int]$f[0]; Pos = [int]$f[1]; Size = [int]$f[2]; Sel = $f[3] -eq 'True'; Toggle = $f[4]; Name = $f[5] } })
}
# WM_GETTEXT (ANSI: [W]::SendMessage binds SendMessageA), since GetWindowText reads nothing from another
# process's controls. [NullString]: a $null title would reach FindWindowEx as "" and match only untitled statics.
function Box-Text($dlg) {
  $t = ''
  $buf = [Runtime.InteropServices.Marshal]::AllocHGlobal(8192)
  try {
    for ($h = [W]::FindWindowEx($dlg, [IntPtr]::Zero, 'Static', [NullString]::Value); $h -ne [IntPtr]::Zero; $h = [W]::FindWindowEx($dlg, $h, 'Static', [NullString]::Value)) {
      $null = [W]::SendMessage($h, 0x0D, [IntPtr]8192, $buf)
      $t += [Runtime.InteropServices.Marshal]::PtrToStringAnsi($buf) + ' '
    }
  } finally { [Runtime.InteropServices.Marshal]::FreeHGlobal($buf) }
  $t
}

# Runs the exe with `$arg`, which ends in a message box: returns @(exit code, box text) once the box is closed.
# `$confirm`: a question box comes first, whose text must match it; it is answered Yes. `$exe`: another copy to run.
# The install question is a task dialog, whose text is not in Static controls: read through UI Automation, it must
# match `$confirm`, have one "Look for new versions" box, unchecked, and Yes (the first of its two buttons) as Enter's
# button; then it is answered Yes (TDM_CLICK_BUTTON), the box ticked first (TDM_CLICK_VERIFICATION) when -Tick.
# `$script:question` says what it read.
function Run-WithBox($arg, $confirm, $exe = $Exe, [switch]$Tick) {
  $script:cur = Start-Process -FilePath $exe -ArgumentList $arg -PassThru; $null = $script:cur.Handle
  $script:dlg = [IntPtr]::Zero
  $asked = [IntPtr]::Zero
  if ($confirm) {
    Wait-Until { $script:dlg = [W]::FindOfProcess([uint32]$script:cur.Id, '#32770'); $script:dlg -ne [IntPtr]::Zero } 5000 | Out-Null
    if ($script:dlg -eq [IntPtr]::Zero) { return @(-1, 'no question box within 5 s') }
    if (Wait-Until { [W]::FindWindowEx($script:dlg, [IntPtr]::Zero, 'DirectUIHWND', [NullString]::Value) -ne [IntPtr]::Zero } 1000) {
      $asked = $script:dlg
      $ui = [W]::FindWindowEx($script:dlg, [IntPtr]::Zero, 'DirectUIHWND', [NullString]::Value)
      # UIA ControlType ids: Text 50020, CheckBox 50002. ToggleState 0 is Off.
      $script:kids = @()
      $null = Wait-Until { $script:kids = @(Get-UiaKids $ui); @($script:kids | Where-Object Type -eq 50020).Count -gt 0 } 3000
      $text = @($script:kids | Where-Object Type -eq 50020 | ForEach-Object Name) -join ' '
      $box = @($script:kids | Where-Object Type -eq 50002)
      $def = [W]::DefaultButton($script:dlg)
      $script:question = "text matches '$confirm'=$($text -match $confirm); check boxes=$($box.Count) state=$(@($box | ForEach-Object Toggle) -join ',') ('$(@($box | ForEach-Object Name) -join ',')'); Enter's button: $def"
      if ($text -notmatch $confirm -or $box.Count -ne 1 -or $box[0].Toggle -ne '0' -or $def -notmatch '^1 of 2 ') {
        $null = [W]::PostMessage($script:dlg, 0x466, [IntPtr]7, [IntPtr]::Zero)  # TDM_CLICK_BUTTON IDNO
        return @(-3, "install question: $script:question; its text: $text")
      }
      if ($Tick) { $null = [W]::PostMessage($script:dlg, 0x471, [IntPtr]1, [IntPtr]::Zero) }
      $null = [W]::PostMessage($script:dlg, 0x466, [IntPtr]6, [IntPtr]::Zero)
      $confirm = $null
    }
  }
  if ($confirm) {
    # The box can be found before its text is set.
    Wait-Until { (Box-Text $script:dlg) -match $confirm } 2000 | Out-Null
    $q = Box-Text $script:dlg
    if ($q -notmatch $confirm) { $null = [W]::PostMessage($script:dlg, 0x111, [IntPtr]7, [IntPtr]::Zero); return @(-3, "question box without '$confirm': $q") }
    $asked = $script:dlg
    $null = [W]::PostMessage($script:dlg, 0x111, [IntPtr]6, [IntPtr]::Zero)  # WM_COMMAND IDYES
  }
  Wait-Until { $script:dlg = [W]::FindOfProcess([uint32]$script:cur.Id, '#32770'); $script:dlg -ne [IntPtr]::Zero -and $script:dlg -ne $asked } 5000 | Out-Null
  if ($script:dlg -eq [IntPtr]::Zero -or $script:dlg -eq $asked) { return @(-1, 'no message box within 5 s') }
  $text = Box-Text $script:dlg
  $null = [W]::PostMessage($script:dlg, 0x10, [IntPtr]::Zero, [IntPtr]::Zero)
  if (-not $script:cur.WaitForExit(3000)) { return @(-2, "still running after its box closed; box: $text") }
  @($script:cur.ExitCode, $text)
}

# A link's text never starts a program: an unregistered scheme (`fbprobe-none:`, nothing on any PC opens it) from the
# command line and from the address bar ends in "Cannot open ... This is not a folder" in filebox's own window, with
# no process started by it and no new Explorer window (1.0.0 handed both to Explorer or to the embedded Explorer view).
function Wait-Refusal {
  $script:dlg = [IntPtr]::Zero
  $null = Wait-Until { $script:dlg = [W]::FindOfProcess([uint32]$script:cur.Id, '#32770'); $script:dlg -ne [IntPtr]::Zero -and (Box-Text $script:dlg) -match 'not a folder' } 5000
  $t = if ($script:dlg -ne [IntPtr]::Zero) { Box-Text $script:dlg } else { '' }
  if ($script:dlg -ne [IntPtr]::Zero) { $null = [W]::PostMessage($script:dlg, 0x10, [IntPtr]::Zero, [IntPtr]::Zero) }
  $t
}
Run-Check 'address-scheme-refused' {
  $link = 'fbprobe-none:/id x'
  $before = Get-Explorers; $openWith = @(Get-Process OpenWith -ErrorAction SilentlyContinue).Count
  try {
    if (-not (Launch-Fresh $link)) { return @('FAIL', 'command line: no main window within 5 s (handed to Explorer?)') }
    $cli = Wait-Refusal
    $null = Wait-Until { [W]::FindOfProcess([uint32]$script:cur.Id, '#32770') -eq [IntPtr]::Zero } 2000
    $null = Wait-Until { (Get-Title $script:main) -ne '' } 2000
    Go-Address $link
    $typed = Wait-Refusal
    Start-Sleep -Milliseconds 500
    $children = @(Get-CimInstance Win32_Process -Filter "ParentProcessId=$($script:cur.Id)")
    $opened = @((Get-Explorers).Keys | Where-Object { -not $before.ContainsKey($_) }).Count
    $asked = @(Get-Process OpenWith -ErrorAction SilentlyContinue).Count - $openWith
    $alive = -not $script:cur.HasExited
    $d = "command line: '$cli'; address bar: '$typed'; children=$($children.Count) new Explorer windows=$opened new OpenWith=$asked alive=$alive"
    if ($cli -match 'Cannot open' -and $typed -match 'Cannot open' -and $children.Count -eq 0 -and $opened -eq 0 -and $asked -le 0 -and $alive) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh }
}

# A link or an `/idlist` beside other arguments starts nothing (1.0.0 handed the whole line to Explorer, which
# started the link): the window opens and says it cannot open them, no process is started and no Explorer window opens.
Run-Check 'cli-link-beside' {
  $before = Get-Explorers
  try {
    if (-not (Launch-FreshArgs 'fbprobe-none:g2 /idlist,:0:0')) { return @('FAIL', 'no main window within 5 s (handed to Explorer?)') }
    $box = Wait-Refusal
    Start-Sleep -Milliseconds 500
    $children = @(Get-CimInstance Win32_Process -Filter "ParentProcessId=$($script:cur.Id)")
    $opened = @((Get-Explorers).Keys | Where-Object { -not $before.ContainsKey($_) }).Count
    $alive = -not $script:cur.HasExited
    $d = "box: '$box'; children=$($children.Count) new Explorer windows=$opened alive=$alive"
    if ($box -match 'Cannot open' -and $children.Count -eq 0 -and $opened -eq 0 -and $alive) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh }
}

# Like Launch-Fresh, for an elevated script (a hosted runner's account): the app gets this account's token as a
# standard user's (Administrators deny-only, privileges removed, medium integrity), so an ACL for administrators
# applies to it. $script:token says what the token holds.
function Launch-FreshRestricted($arg) {
  if (-not ('FileboxSmoke.Restricted' -as [type])) {
    Add-Type @'
using System; using System.ComponentModel; using System.Runtime.InteropServices; using System.Text;
namespace FileboxSmoke { public static class Restricted {
  [StructLayout(LayoutKind.Sequential, CharSet=CharSet.Unicode)] struct STARTUPINFO {
    public int cb; public string reserved, desktop, title; public int x, y, w, h, cx, cy, fill, flags; public short show, cb2; public IntPtr p2, stdin, stdout, stderr; }
  [StructLayout(LayoutKind.Sequential)] struct PROCESS_INFORMATION { public IntPtr process, thread; public int pid, tid; }
  [StructLayout(LayoutKind.Sequential)] struct LABEL { public IntPtr sid; public uint attr; }
  [DllImport("advapi32.dll", SetLastError=true)] static extern bool SaferCreateLevel(uint scope, uint level, uint flags, out IntPtr h, IntPtr reserved);
  [DllImport("advapi32.dll", SetLastError=true)] static extern bool SaferComputeTokenFromLevel(IntPtr level, IntPtr inToken, out IntPtr outToken, uint flags, IntPtr reserved);
  [DllImport("advapi32.dll")] static extern bool SaferCloseLevel(IntPtr h);
  [DllImport("advapi32.dll", CharSet=CharSet.Unicode, SetLastError=true)] static extern bool ConvertStringSidToSidW(string s, out IntPtr sid);
  [DllImport("advapi32.dll", CharSet=CharSet.Unicode, SetLastError=true)] static extern bool ConvertSidToStringSidW(IntPtr sid, out IntPtr s);
  [DllImport("advapi32.dll")] static extern int GetLengthSid(IntPtr sid);
  [DllImport("advapi32.dll", SetLastError=true)] static extern bool SetTokenInformation(IntPtr t, int cls, ref LABEL info, int size);
  [DllImport("advapi32.dll", SetLastError=true)] static extern bool GetTokenInformation(IntPtr t, int cls, IntPtr info, int size, out int ret);
  [DllImport("advapi32.dll", CharSet=CharSet.Unicode, SetLastError=true)] static extern bool CreateProcessAsUserW(IntPtr t, string app, StringBuilder cmd, IntPtr pa, IntPtr ta, bool inherit, uint flags, IntPtr env, string dir, ref STARTUPINFO si, out PROCESS_INFORMATION pi);
  [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr h);
  [DllImport("kernel32.dll")] static extern IntPtr LocalFree(IntPtr h);
  static IntPtr Query(IntPtr t, int cls) {
    int n; GetTokenInformation(t, cls, IntPtr.Zero, 0, out n);
    IntPtr b = Marshal.AllocHGlobal(n); if (!GetTokenInformation(t, cls, b, n, out n)) throw new Win32Exception(); return b;
  }
  static string Sid(IntPtr p) { IntPtr s; ConvertSidToStringSidW(p, out s); string r = Marshal.PtrToStringUni(s); LocalFree(s); return r; }
  public static string Info;
  // Starts `cmd` with the current token at the Safer "normal user" level, at medium integrity; answers the pid.
  public static int Start(string exe, string cmd) {
    IntPtr level, token;
    if (!SaferCreateLevel(2 /* USER */, 0x20000 /* NORMALUSER */, 1 /* OPEN */, out level, IntPtr.Zero)) throw new Win32Exception();
    try { if (!SaferComputeTokenFromLevel(level, IntPtr.Zero, out token, 0, IntPtr.Zero)) throw new Win32Exception(); } finally { SaferCloseLevel(level); }
    try {
      // The Safer token keeps the elevated integrity level; medium is a standard user's.
      IntPtr medium; if (!ConvertStringSidToSidW("S-1-16-8192", out medium)) throw new Win32Exception();
      LABEL l = new LABEL { sid = medium, attr = 0x20 /* SE_GROUP_INTEGRITY */ };
      bool set = SetTokenInformation(token, 25 /* TokenIntegrityLevel */, ref l, Marshal.SizeOf(typeof(LABEL)) + GetLengthSid(medium));
      int err = Marshal.GetLastWin32Error(); LocalFree(medium); if (!set) throw new Win32Exception(err);
      IntPtr p = Query(token, 3 /* TokenPrivileges */); int privileges = Marshal.ReadInt32(p); Marshal.FreeHGlobal(p);
      IntPtr g = Query(token, 2 /* TokenGroups */); string admins = "absent";
      for (int i = 0, n = Marshal.ReadInt32(g); i < n; i++) {
        IntPtr e = g + IntPtr.Size + i * 2 * IntPtr.Size;
        if (Sid(Marshal.ReadIntPtr(e)) == "S-1-5-32-544") admins = "0x" + Marshal.ReadInt32(e + IntPtr.Size).ToString("x");
      }
      Marshal.FreeHGlobal(g);
      IntPtr il = Query(token, 25); string integrity = Sid(Marshal.ReadIntPtr(il)); Marshal.FreeHGlobal(il);
      Info = "privileges=" + privileges + " Administrators attributes=" + admins + " (0x10 deny-only) integrity " + integrity;
      STARTUPINFO si = new STARTUPINFO(); si.cb = Marshal.SizeOf(typeof(STARTUPINFO)); PROCESS_INFORMATION pi;
      if (!CreateProcessAsUserW(token, exe, new StringBuilder(cmd), IntPtr.Zero, IntPtr.Zero, false, 0, IntPtr.Zero, null, ref si, out pi)) throw new Win32Exception();
      CloseHandle(pi.thread); CloseHandle(pi.process); return pi.pid;
    } finally { CloseHandle(token); }
  }
} }
'@
  }
  $script:fake = Join-Path $env:TEMP "filebox-smoke-appdata-$PID"
  New-Profile $script:fake
  $appdata = $env:APPDATA
  try { $env:APPDATA = $script:fake; $id = [FileboxSmoke.Restricted]::Start($Exe, ('"{0}" "{1}"' -f $Exe, $arg)) } finally { $env:APPDATA = $appdata }
  $script:token = [FileboxSmoke.Restricted]::Info
  # An app that exited already is a FAIL (no main window), not a SKIP.
  $script:cur = Get-Process -Id $id -ErrorAction SilentlyContinue; if (-not $script:cur) { return $false }
  $null = $script:cur.Handle
  $script:main = Get-Main $script:cur
  $script:main -ne [IntPtr]::Zero
}

Run-Check 'address-asks-permission' {
  # A folder only administrators may read (a scratch one, its ACL put back at the end). Opened at start, as a restored
  # tab would be, nothing asks; typed in the address bar, Windows' own question comes up over the window, which waits
  # disabled. It is cancelled (never Continue, which would change the folder's permissions), the window comes back with
  # today's "Access denied", and F5 asks nothing. An account that reads the folder anyway (elevated, as on a hosted
  # runner) starts the app with its token as a standard user's.
  $dir = Join-Path $env:TEMP "filebox-smoke-ask-$PID"
  New-Item -ItemType Directory -Path $dir -Force | Out-Null
  Set-Content -Path (Join-Path $dir 'a.txt') -Value 'x'
  # On a hosted runner the folder also holds an explicit entry for this user, which /grant:r keeps (measured): it goes too.
  $null = icacls $dir /inheritance:r /grant:r '*S-1-5-32-544:(OI)(CI)F' '*S-1-5-18:(OI)(CI)F'
  $null = icacls $dir /remove:g "*$([Security.Principal.WindowsIdentity]::GetCurrent().User.Value)"
  $script:token = ''
  try {
    if (Test-Path -LiteralPath (Join-Path $dir 'a.txt') -ErrorAction SilentlyContinue) {
      # A FAIL, not a SKIP: CI runs this way, and a route that breaks on a new image must not go back to skipping.
      try { $started = Launch-FreshRestricted $dir } catch { return @('FAIL', "this account reads the folder anyway and no standard user's token could start the app: $($_.Exception.Message)") }
    } else { $started = Launch-Fresh $dir }
    if (-not $started) { return @('FAIL', "no main window within 5 s $script:token") }
    $box = { [W]::VisibleOfProcess([uint32]$script:cur.Id, '#32770') }
    $null = Wait-Until { (Get-Status) -match 'denied' } 5000
    $atStart = Wait-Until { (& $box) -ne [IntPtr]::Zero } 1500
    # Typing the place shown is a refresh: away first.
    Go-Address $env:TEMP
    $null = Wait-Until { (Get-Title $script:main) -eq "$(Split-Path $env:TEMP -Leaf)" } 5000
    Go-Address $dir
    $asked = Wait-Until { (& $box) -ne [IntPtr]::Zero } 5000
    $dlg = & $box
    $owner = [W]::GetWindow($dlg, 4) -eq $script:main
    $disabled = -not [W]::IsWindowEnabled($script:main)
    # Windows' box is titled with the folder's name (measured), in Windows' language.
    $title = Get-Title $dlg
    if ($asked) { $null = [W]::PostMessage($dlg, 0x111, [IntPtr]2, [IntPtr]::Zero) }  # IDCANCEL
    $closed = Wait-Until { (& $box) -eq [IntPtr]::Zero } 3000
    $enabled = Wait-Until { [W]::IsWindowEnabled($script:main) } 3000
    $status = ''; $null = Wait-Until { ($script:status = Get-Status) -match 'denied' } 3000; $status = $script:status
    $null = Send-Command 4
    $onRefresh = Wait-Until { (& $box) -ne [IntPtr]::Zero } 2000
    if ($onRefresh) { $null = [W]::PostMessage((& $box), 0x111, [IntPtr]2, [IntPtr]::Zero) }
    $d = "at start asked=$atStart; typed: asked=$asked owned by the window=$owner window disabled=$disabled title '$title'; Cancel: closed=$closed window enabled=$enabled status '$status'; F5 asked=$onRefresh alive=$(-not $script:cur.HasExited)$(if ($script:token) { "; standard user's token: $script:token" })"
    if (-not $atStart -and $asked -and $owner -and $disabled -and $title -eq (Split-Path $dir -Leaf) -and $closed -and $enabled -and $status -match 'denied' -and -not $onRefresh -and -not $script:cur.HasExited) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh; $null = icacls $dir /reset /t /q; Remove-Item $dir -Recurse -Force -ErrorAction SilentlyContinue }
}

Run-Check 'live-update-folder-gone' {
  # The folder shown is deleted elsewhere: the tab goes to its nearest parent that exists (a change notification, as
  # F5 and a removed drive would), and Back still holds the place.
  $dir = Join-Path $env:TEMP "filebox-smoke-gone-$PID"
  $dead = Join-Path $dir 'a\b'
  New-Item -ItemType Directory -Path $dead -Force | Out-Null
  try {
    if (-not (Launch-Fresh $dead)) { return @('FAIL', 'no main window within 5 s') }
    if (-not (Wait-Until { (Get-Title $script:main) -eq 'b' } 5000)) { return @('FAIL', "not on the folder: '$(Get-Title $script:main)'") }
    Start-Sleep -Milliseconds 500
    Remove-Item (Join-Path $dir 'a') -Recurse -Force
    $leaf = Split-Path $dir -Leaf
    $moved = Wait-Until { (Get-Title $script:main) -eq "$leaf" } 5000
    $byWatch = $moved
    # F5 leads to the same code.
    if (-not $moved) { $null = Send-Command 4; $moved = Wait-Until { (Get-Title $script:main) -eq "$leaf" } 5000 }
    $box = [W]::FindOfProcess([uint32]$script:cur.Id, '#32770')
    $d = "after deleting a\b and a: by the change watch=$byWatch; title '$(Get-Title $script:main)', status '$(Get-Status)', message box=$($box -ne [IntPtr]::Zero)"
    if ($moved -and $box -eq [IntPtr]::Zero) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh; Remove-Item $dir -Recurse -Force -ErrorAction SilentlyContinue }
}

Run-Check 'session-restart-flag' {
  # Windows starts the app with --restart after a restart for an update (RegisterApplicationRestart): the saved tabs
  # come back, the active one active, though restore_tabs is off (a fresh profile's default). A run on a scratch
  # registry (this script's) never registers, so no smoke process can come back after a restart.
  $a = Join-Path $env:TEMP "filebox-smoke-restart-a-$PID"; $b = Join-Path $env:TEMP "filebox-smoke-restart-b-$PID"
  New-Item -ItemType Directory -Path $a, $b -Force | Out-Null
  $script:fake = Join-Path $env:TEMP "filebox-smoke-appdata-$PID"
  New-Profile $script:fake
  $ses = Join-Path $script:fake 'filebox\session.txt'
  Set-Content -Path $ses -Value "tab=$a`r`ntab=$b`r`nactive=1`r`n"
  $appdata = $env:APPDATA
  try {
    $env:APPDATA = $script:fake
    $script:cur = Start-Process -FilePath $Exe -ArgumentList '--restart' -PassThru; $null = $script:cur.Handle
    $script:main = Get-Main $script:cur
  } finally { $env:APPDATA = $appdata }
  try {
    if ($script:main -eq [IntPtr]::Zero) { return @('FAIL', 'no main window within 5 s') }
    $active = Wait-Until { (Get-Title $script:main) -eq "$(Split-Path $b -Leaf)" } 5000
    $null = Send-Command 31  # Ctrl+1
    $first = Wait-Until { (Get-Title $script:main) -eq "$(Split-Path $a -Leaf)" } 3000
    # A tab switch saves the session, which is where a window registers.
    $saved = Wait-Until { (Get-Content -LiteralPath $ses -Raw) -match 'format=' } 5000
    $sb = New-Object System.Text.StringBuilder 1100; [uint32]$size = 1100; [uint32]$flags = 0
    $hr = [W]::GetApplicationRestartSettings($script:cur.Handle, $sb, [ref]$size, [ref]$flags)
    $d = "second tab active=$active, first tab there=$first; session saved=$saved; restart registration 0x{0:X8} (want not found)" -f $hr
    if ($active -and $first -and $saved -and $hr -ne 0) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh; Remove-Item $a, $b -Recurse -Force -ErrorAction SilentlyContinue }
}

Run-Check 'session-damaged-settings' {
  # A settings.ini that is not text: filebox starts with the defaults, says so once, and leaves the file as it was
  # with a copy in settings.ini.bad. A setting changed then (Compact view) is saved and there after a restart; the copy
  # stays.
  $script:fake = Join-Path $env:TEMP "filebox-smoke-appdata-$PID"
  New-Profile $script:fake
  $ini = Join-Path $script:fake 'filebox\settings.ini'
  $bytes = [byte[]](0xFF, 0x00, 0x13, 0x37, 0xC3, 0x28, 0x0A)
  [IO.File]::WriteAllBytes($ini, $bytes)
  $appdata = $env:APPDATA
  try {
    $env:APPDATA = $script:fake
    try { $up = Launch 'C:\Windows' } finally { $env:APPDATA = $appdata }
    if (-not $up) { return @('FAIL', 'no main window within 5 s') }
    $script:dlg = [IntPtr]::Zero
    $null = Wait-Until { $script:dlg = [W]::FindOfProcess([uint32]$script:cur.Id, '#32770'); $script:dlg -ne [IntPtr]::Zero -and (Box-Text $script:dlg) -match 'settings\.ini\.bad' } 5000
    $text = if ($script:dlg -ne [IntPtr]::Zero) { Box-Text $script:dlg } else { '' }
    if ($script:dlg -ne [IntPtr]::Zero) { $null = [W]::PostMessage($script:dlg, 0x10, [IntPtr]::Zero, [IntPtr]::Zero) }
    $null = Wait-Until { (Get-Title $script:main) -eq 'Windows' } 5000
    Stop-App $script:cur; Start-Sleep -Milliseconds 300
    $kept = [Convert]::ToBase64String([IO.File]::ReadAllBytes($ini)) -eq [Convert]::ToBase64String($bytes)
    $copy = (Test-Path "$ini.bad") -and [Convert]::ToBase64String([IO.File]::ReadAllBytes("$ini.bad")) -eq [Convert]::ToBase64String($bytes)
    # A second start says nothing: the copy is already there.
    $env:APPDATA = $script:fake
    try { $null = Launch 'C:\Windows' } finally { $env:APPDATA = $appdata }
    $again = Wait-Until { [W]::FindOfProcess([uint32]$script:cur.Id, '#32770') -ne [IntPtr]::Zero } 2500
    $title = Get-Title $script:main
    $null = Send-Command 77
    $saved = Wait-Until { [IO.File]::ReadAllText($ini) -match '(?m)^compact_view=true' } 3000
    Stop-App $script:cur; Start-Sleep -Milliseconds 300
    $env:APPDATA = $script:fake
    try { $null = Launch 'C:\Windows' } finally { $env:APPDATA = $appdata }
    $null = Wait-Until { (Get-Title $script:main) -eq 'Windows' } 5000
    $saved = $saved -and [IO.File]::ReadAllText($ini) -match '(?m)^compact_view=true'
    $still = [Convert]::ToBase64String([IO.File]::ReadAllBytes("$ini.bad")) -eq [Convert]::ToBase64String($bytes)
    $d = "box: '$text'; file kept=$kept; settings.ini.bad=$copy; a box on the second start=$again; title '$title'; a changed setting saved and kept by a restart=$saved, the copy still there=$still"
    if ($text -match 'settings\.ini\.bad' -and $kept -and $copy -and -not $again -and $saved -and $still) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh }
}

Run-Check 'address-control-panel' {
  # Control Panel's CompareIDs is not a total order: the standard sort panicked on it (exit 0xC0000409). The shared sort
  # (core folder.rs stable_sort_by) takes any answer. Its All Items view sorts the most rows.
  try {
    $out = @()
    foreach ($place in 'shell:ControlPanelFolder', 'shell:::{21EC2020-3AEA-1069-A2DD-08002B30309D}') {
      if (-not (Launch-Fresh $place)) { return @('FAIL', "${place}: no main window within 5 s") }
      $null = Wait-Until { (Get-Count $script:main) -ge 1 } 5000
      Start-Sleep -Seconds 2; $script:cur.Refresh()
      $alive = -not $script:cur.HasExited
      $out += "$place alive=$alive count=$(if ($alive) { Get-Count $script:main } else { "exit 0x{0:X8}" -f $script:cur.ExitCode })"
      if (-not $alive) { return @('FAIL', ($out -join '; ')) }
      Remove-Fresh
    }
    @('PASS', ($out -join '; '))
  } finally { Remove-Fresh }
}

Run-Check 'install-scratch' {
  # --install, --register by the installed copy, then --uninstall against a scratch install folder and a scratch
  # registry base (never the real HKCU Classes, App Paths, Uninstall key or Start menu): the undocumented
  # FILEBOX_INSTALL_DIR / FILEBOX_REG_BASE overrides.
  # The overrides are set for the whole run (top of the script); an exe that does not know them would write the
  # real ones, so it is not run at all.
  if (-not [Text.Encoding]::ASCII.GetString([IO.File]::ReadAllBytes($Exe)).Contains('FILEBOX_REG_BASE')) { return @('FAIL', "$Exe has no FILEBOX_REG_BASE override; not run against the real registry") }
  $root = $ScratchInstall
  $dir = $env:FILEBOX_INSTALL_DIR
  $hk = "HKCU:\$ScratchReg"
  $clsid = '{52205fd8-5dfb-447d-801a-d0b52f2e83e1}'
  $keys = @('Classes\Folder\shell\open\command', 'Classes\Directory\shell\open\command', 'Classes\Drive\shell\open\command',
    "Classes\CLSID\$clsid\shell\open\command", "Classes\CLSID\$clsid\shell\opennewwindow\command",
    'Microsoft\Windows\CurrentVersion\App Paths\explorer.exe')
  $arp = "$hk\Microsoft\Windows\CurrentVersion\Uninstall\filebox"
  $startLnk = Join-Path $env:FILEBOX_PROGRAMS_DIR 'filebox.lnk'; $deskLnk = Join-Path $env:FILEBOX_STARTUP_DIR 'filebox desktop menu.lnk'
  Remove-Item $root -Recurse -Force -ErrorAction SilentlyContinue
  New-Item -ItemType Directory -Path $env:FILEBOX_PROGRAMS_DIR, $env:FILEBOX_STARTUP_DIR -Force | Out-Null
  try {
    # The standalone install: the program, its Start menu shortcut and Apps and Features entry, no association. Its
    # question's "Look for new versions" box, ticked, turns the check on in the profile.
    $ini = Join-Path $env:APPDATA 'filebox\settings.ini'
    $was = (Test-Path $ini) -and (Get-Content -Raw $ini) -match '(?m)^check_updates=true'
    $script:question = ''
    $r = Run-WithBox '--install' 'the running copy is replaced' -Tick
    # Nothing installed: the steps below have no copy to run.
    if ($r[0] -ne 0) { return @('FAIL', "install exit=$($r[0]): $($r[1])") }
    $asked = -not $was -and (Get-Content -Raw $ini) -match '(?m)^check_updates=true'
    $early = @($keys | Where-Object { Test-Path -LiteralPath "$hk\$_" })
    $u0 = (Get-ItemProperty -LiteralPath $arp -ErrorAction SilentlyContinue).UninstallString
    $files = (Test-Path (Join-Path $dir 'filebox.exe')) -and (Test-Path (Join-Path $dir 'install.txt')) -and (Test-Path $startLnk)
    $desk0 = Test-Path $deskLnk
    # Then the take-over, run by the installed copy as master-install.ps1 does.
    $g = Run-WithBox '--register' 'Make Filebox the default file manager' (Join-Path $dir 'filebox.exe')
    $missing = @($keys | Where-Object { -not ((Get-ItemProperty -LiteralPath "$hk\$_" -ErrorAction SilentlyContinue).'(default)' -like "*$dir*") })
    $desk = Test-Path $deskLnk
    $u = Run-WithBox '--uninstall' 'Uninstall Filebox'
    $left = @(@($hk, $dir, $startLnk, $deskLnk) | Where-Object { Test-Path -LiteralPath $_ })
    if (-not $TestRootExisted -and (Test-Path 'HKCU:\Software\filebox-test')) { $left += 'HKCU:\Software\filebox-test' }
    $d = "install exit=$($r[0]) question: [$script:question] exe+install.txt+Start shortcut=$files check_updates turned on by its question=$asked desktop shortcut=$desk0 association keys after install=[$($early -join ', ')] UninstallString=$u0; register exit=$($g[0]) missing keys=[$($missing -join ', ')] desktop shortcut=$desk; uninstall exit=$($u[0]) left=[$($left -join ', ')]"
    if ($r[0] -eq 0 -and $files -and $asked -and -not $desk0 -and $early.Count -eq 0 -and $u0 -like '*--uninstall --quiet' -and $g[0] -eq 0 -and $missing.Count -eq 0 -and $desk -and $u[0] -eq 0 -and $left.Count -eq 0) { @('PASS', "install: exe + Start shortcut + Apps entry only; --register: 6 keys + desktop shortcut; all gone after --uninstall; $d") }
    else { @('FAIL', "$d; install box: $($r[1]); register box: $($g[1]); uninstall box: $($u[1])") }
  } finally {
    # The ticked box turned the check on in the shared scratch profile: off again, so no later launch asks GitHub.
    if ($ini -and (Test-Path $ini)) { [IO.File]::WriteAllText($ini, ((Get-Content -Raw $ini) -replace '(?m)^check_updates=true', 'check_updates=false')) }
    Remove-Item -LiteralPath $hk -Recurse -Force -ErrorAction SilentlyContinue
    if (-not $TestRootExisted) { Remove-Item 'HKCU:\Software\filebox-test' -Recurse -Force -ErrorAction SilentlyContinue }
    Remove-Item $root -Recurse -Force -ErrorAction SilentlyContinue
    New-Item -ItemType Directory -Path $env:FILEBOX_PROGRAMS_DIR, $env:FILEBOX_STARTUP_DIR -Force | Out-Null
  }
}

Run-Check 'setup' {
  # The setup window under the release's file name, started without arguments, on the scratch places: Cancel writes
  # nothing, also when Enter presses it; a first Install (Enter) with every option but the launch ticked installs, imports
  # what --import-explorer does, turns the update check on and takes over; over that (--setup) the boxes show what is
  # set, Install puts back a missing folder key, and with the first box cleared gives folders back and opens the copy.
  if (-not [Text.Encoding]::ASCII.GetString([IO.File]::ReadAllBytes($Exe)).Contains('FILEBOX_REG_BASE')) { return @('FAIL', "$Exe has no FILEBOX_REG_BASE override; not run against the real registry") }
  $root = $ScratchInstall; $dir = $env:FILEBOX_INSTALL_DIR; $hk = "HKCU:\$ScratchReg"
  $folderKey = "$hk\Classes\Folder\shell\open\command"
  $ini = Join-Path $env:APPDATA 'filebox\settings.ini'
  $setup = Join-Path $env:TEMP "filebox-setup-smoke-$PID.exe"
  $script:app = $null
  # Opens the window: its check boxes as '0110' (default, import, updates, launch).
  $open = { param($arg)
    $a = @{ FilePath = $setup; PassThru = $true }; if ($arg) { $a.ArgumentList = $arg }
    $script:cur = Start-Process @a; $null = $script:cur.Handle
    $null = Wait-Until { $script:dlg = [W]::FindOfProcess([uint32]$script:cur.Id, 'FileboxSetup'); $script:dlg -ne [IntPtr]::Zero -and [W]::IsWindowVisible($script:dlg) } 5000
    -join (600..603 | ForEach-Object { [int][W]::SendMessage([W]::GetDlgItem($script:dlg, $_), 0xF0, [IntPtr]::Zero, [IntPtr]::Zero) }) }
  $shot = { param($name) if ($env:FILEBOX_SMOKE_SHOTS) { $b = Get-WindowBitmap $script:dlg; $b.Save((Join-Path $env:FILEBOX_SMOKE_SHOTS $name), [System.Drawing.Imaging.ImageFormat]::Png); $b.Dispose() } }
  $click = { param($id) $null = [W]::SendMessage([W]::GetDlgItem($script:dlg, $id), 0xF5, [IntPtr]::Zero, [IntPtr]::Zero) }
  $press = { param($id) $null = [W]::PostMessage($script:dlg, 0x111, [IntPtr]$id, [IntPtr]::Zero) }
  $key = { param($id, $vk) $null = [W]::PostMessage([W]::GetDlgItem($script:dlg, $id), 0x100, [IntPtr]$vk, [IntPtr]::Zero) }
  # The box that ends an install without the launch: its text, then closed.
  $finish = {
    $script:box = [IntPtr]::Zero
    $null = Wait-Until { $script:box = [W]::FindOfProcess([uint32]$script:cur.Id, '#32770'); $script:box -ne [IntPtr]::Zero } 15000
    if ($script:box -ne [IntPtr]::Zero) { Box-Text $script:box; $null = [W]::PostMessage($script:box, 0x10, [IntPtr]::Zero, [IntPtr]::Zero) } else { 'no box' } }
  $keys = { (Get-Content $ini | Where-Object { $_ -and $_ -notmatch '^check_updates=' } | Sort-Object) -join '|' }
  $exit = { if ($script:cur.WaitForExit(15000)) { $script:cur.ExitCode } else { 'running' } }
  $check = { (Get-Content -Raw $ini) -match '(?m)^check_updates=true' }
  Remove-Item $root -Recurse -Force -ErrorAction SilentlyContinue
  New-Item -ItemType Directory -Path $env:FILEBOX_PROGRAMS_DIR, $env:FILEBOX_STARTUP_DIR -Force | Out-Null
  try {
    Copy-Item $Exe $setup
    $before = Get-Content -Raw $ini
    $on1 = & $open; & $shot 'setup-new.png'; & $key 1 9; & $key 2 13; $x1 = & $exit
    $clean = -not (Test-Path $dir) -and -not (Test-Path $hk) -and (Get-Content -Raw $ini) -eq $before
    # What the import writes over the same profile, for the comparison below.
    $p = Start-Process $Exe -ArgumentList '--import-explorer', '--quiet' -PassThru -Wait; $want = & $keys; $some = $want -ne (($before -split "`r?`n" | Where-Object { $_ -and $_ -notmatch '^check_updates=' } | Sort-Object) -join '|')
    [IO.File]::WriteAllText($ini, $before)
    $null = & $open
    & $click 600; & $click 602; & $click 603; & $key 600 13
    $done = & $finish; $x2 = & $exit; $imported = (& $keys) -eq $want
    $made = (Test-Path (Join-Path $dir 'filebox.exe')) -and (Test-Path (Join-Path $env:FILEBOX_PROGRAMS_DIR 'filebox.lnk')) -and (Test-Path (Join-Path $env:FILEBOX_STARTUP_DIR 'filebox desktop menu.lnk'))
    $took = (Get-ItemProperty -LiteralPath $folderKey -ErrorAction SilentlyContinue).'(default)' -like "*$dir*"
    $asks = & $check
    Remove-Item -LiteralPath ($folderKey -replace 'Folder', 'Drive') -Recurse
    $on2 = & $open '--setup'; & $shot 'setup-installed.png'
    & $click 603; & $press 1; $null = & $finish; $null = & $exit
    $fixed = Test-Path -LiteralPath ($folderKey -replace 'Folder', 'Drive')
    $null = & $open '--setup'
    & $click 600; & $click 602; & $press 1; $x3 = & $exit
    $null = Wait-Until { $script:app = Get-Process filebox -ErrorAction SilentlyContinue | Where-Object { $_.Path -like "$dir\*" } | Select-Object -First 1; $script:app } 5000
    $null = Wait-Until { [W]::FindOfProcess([uint32]$script:app.Id, 'FileboxMain') -ne [IntPtr]::Zero } 8000
    $opened = $script:app -and [W]::FindOfProcess([uint32]$script:app.Id, 'FileboxMain') -ne [IntPtr]::Zero
    $back = -not (Test-Path -LiteralPath $folderKey) -and -not (& $check) -and (Test-Path (Join-Path $dir 'filebox.exe'))
    $d = "boxes on a new install=$on1, cancel exit=$x1 wrote nothing=$clean; install exit=$x2 ('$done') files+shortcuts=$made default=$took update check=$asks imported as --import-explorer=$imported (it had something to write=$some); missing key put back=$fixed; boxes over it=$on2, exit=$x3 folders and update check given back=$back opened=$opened"
    if ($on1 -eq '0101' -and $x1 -eq 2 -and $clean -and $x2 -eq 0 -and $done -match 'is installed' -and $made -and $took -and $asks -and $imported -and $fixed -and $on2 -eq '1011' -and $x3 -eq 0 -and $back -and $opened) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally {
    Stop-App $script:cur
    Get-Process filebox -ErrorAction SilentlyContinue | Where-Object { $_.Path -like "$dir\*" } | ForEach-Object { Stop-App $_ }
    if ($before) { [IO.File]::WriteAllText($ini, $before) }
    Remove-Item -LiteralPath $hk -Recurse -Force -ErrorAction SilentlyContinue
    if (-not $TestRootExisted) { Remove-Item 'HKCU:\Software\filebox-test' -Recurse -Force -ErrorAction SilentlyContinue }
    Remove-Item $root, $setup -Recurse -Force -ErrorAction SilentlyContinue
    New-Item -ItemType Directory -Path $env:FILEBOX_PROGRAMS_DIR, $env:FILEBOX_STARTUP_DIR -Force | Out-Null
  }
}

Run-Check 'sftp' {
  # scripts\sftp-check.ps1 against an OpenSSH server in a local Docker context (scripts\sftp-server): host key question,
  # password prompt, listing, Copy, Paste, rename, delete, new folder, a changed key refused, no ssh.exe left. It
  # prints SKIP when ssh.exe or the Docker context is missing (hosted runners have no Docker context).
  $ps = Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\powershell.exe'
  $out = @(& $ps -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'sftp-check.ps1') -Exe $Exe 2>&1 | ForEach-Object { "$_" })
  $d = ($out | Where-Object { $_ -match '^(PASS|FAIL|SKIP)' }) -join ' / '
  if ($out -match '^SKIP') { @('SKIP', $d) } elseif (-not ($out -match '^FAIL') -and $out -match '^PASS') { @('PASS', $d) } else { @('FAIL', $d) }
}

Run-Check 'install-scripts' {
  # The two installers the user runs: master-install.ps1 (install.ps1, a .reg backup, then --register) and
  # restore-explorer.ps1 -RemoveProgram, which needs no working exe. Same scratch folders and registry base as above,
  # passed as parameters; they run in a child PowerShell so their environment changes stay there.
  $root = $ScratchInstall; $dir = $env:FILEBOX_INSTALL_DIR; $hk = "HKCU:\$ScratchReg"
  if ($ScratchReg -notlike 'Software\filebox-test\*' -or $dir -notlike '*filebox-smoke-*') { return @('FAIL', "not a scratch target: $ScratchReg $dir") }
  $startLnk = Join-Path $env:FILEBOX_PROGRAMS_DIR 'filebox.lnk'; $deskLnk = Join-Path $env:FILEBOX_STARTUP_DIR 'filebox desktop menu.lnk'
  $ps = Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\powershell.exe'
  $common = @('-InstallDir', "`"$dir`"", '-RegBase', "`"$ScratchReg`"", '-ProgramsDir', "`"$env:FILEBOX_PROGRAMS_DIR`"", '-StartupDir', "`"$env:FILEBOX_STARTUP_DIR`"", '-Quiet')
  $run = { param($script, $more) $p = Start-Process -FilePath $ps -ArgumentList (@('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', "`"$(Join-Path $PSScriptRoot $script)`"") + $more + $common) -WindowStyle Hidden -Wait -PassThru; $p.ExitCode }
  Remove-Item $root -Recurse -Force -ErrorAction SilentlyContinue
  New-Item -ItemType Directory -Path $env:FILEBOX_PROGRAMS_DIR, $env:FILEBOX_STARTUP_DIR -Force | Out-Null
  $backups = Join-Path $env:LOCALAPPDATA 'filebox\backup'
  $before = @(Get-ChildItem $backups -Filter '*.reg' -ErrorAction SilentlyContinue).Count
  try {
    # install.ps1 disables automatic updates: check_updates=false in the profile, whatever it was.
    $ini = Join-Path $env:APPDATA 'filebox\settings.ini'
    if (Test-Path $ini) { [IO.File]::WriteAllText($ini, ((Get-Content -Raw $ini) -replace '(?m)^check_updates=false', 'check_updates=true')) }
    $m = & $run 'master-install.ps1' @('-Exe', "`"$Exe`"", '-NoImport')
    $off = (Test-Path $ini) -and (Get-Content -Raw $ini) -match '(?m)^check_updates=false'
    $keys = @('Classes\Folder\shell\open\command', 'Classes\Directory\shell\open\command', 'Classes\Drive\shell\open\command') | Where-Object { (Get-ItemProperty -LiteralPath "$hk\$_" -ErrorAction SilentlyContinue).'(default)' -like "*$dir*" }
    $made = (Test-Path (Join-Path $dir 'filebox.exe')) -and (Test-Path $startLnk) -and (Test-Path $deskLnk) -and (Test-Path "$hk\Microsoft\Windows\CurrentVersion\Uninstall\filebox")
    $bak = @(Get-ChildItem $backups -Filter '*.reg' -ErrorAction SilentlyContinue).Count -gt $before
    $r = & $run 'restore-explorer.ps1' @('-RemoveProgram')
    # The base key itself stays (on the real base it is HKCU\Software): only something under it counts.
    $base = Get-Item -LiteralPath $hk -ErrorAction SilentlyContinue
    $left = @(@($dir, $startLnk, $deskLnk) | Where-Object { Test-Path -LiteralPath $_ })
    if ($base -and ($base.SubKeyCount -or $base.ValueCount)) { $left += "$hk (not empty)" }
    $d = "master-install exit=$m (exe, both shortcuts, Apps entry=$made; $(@($keys).Count)/3 folder keys; .reg backup=$bak; check_updates=false=$off); restore-explorer -RemoveProgram exit=$r left=[$($left -join ', ')]"
    if ($m -eq 0 -and $made -and @($keys).Count -eq 3 -and $bak -and $off -and $r -eq 0 -and $left.Count -eq 0) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally {
    # A failed install leaves the check on: no later smoke check may ask GitHub for a version.
    if ($ini -and (Test-Path $ini)) { [IO.File]::WriteAllText($ini, ((Get-Content -Raw $ini) -replace '(?m)^check_updates=true', 'check_updates=false')) }
    Remove-Item -LiteralPath $hk -Recurse -Force -ErrorAction SilentlyContinue
    if (-not $TestRootExisted) { Remove-Item 'HKCU:\Software\filebox-test' -Recurse -Force -ErrorAction SilentlyContinue }
    Remove-Item $root -Recurse -Force -ErrorAction SilentlyContinue
    New-Item -ItemType Directory -Path $env:FILEBOX_PROGRAMS_DIR, $env:FILEBOX_STARTUP_DIR -Force | Out-Null
  }
}

Run-Check 'explorer-args' {
  # explorer.exe's own argument forms, as programs pass them once filebox answers for explorer.exe.
  $dir = Join-Path $env:TEMP "filebox-smoke-args-$PID"
  New-Item -ItemType Directory -Path $dir -Force | Out-Null
  $file = Join-Path $dir 'pick.txt'; Set-Content -Path $file -Value 'x'
  $want = "$(Split-Path $dir -Leaf)"
  $out = @(); $ok = $true
  try {
    # Start-App quotes the argument: "<dir>\" reaches the exe as <dir>" (the trailing-quote artefact).
    # An unknown switch is skipped, and an /idlist that names a path is that path, as Windows' own commands write it.
    $before = (Get-Explorers).Count
    foreach ($arg in @("/select,$file", "/e,$dir", "$dir\", "/zzz,$dir", "/separate,/idlist,:0:0,$dir")) {
      if (-not (Launch $arg)) { $ok = $false; $out += "'$arg': no window"; continue }
      $titled = Wait-Until { (Get-Title $script:main) -eq $want -and (Get-Count $script:main) -eq 1 } 4000
      if ($arg -like '/select,*') { $titled = $titled -and (Wait-Until { [int][W]::SendMessage((Get-List $script:main), 0x1032, [IntPtr]::Zero, [IntPtr]::Zero) -eq 1 } 2000) }
      $sel = [int][W]::SendMessage((Get-List $script:main), 0x1032, [IntPtr]::Zero, [IntPtr]::Zero)
      if (-not $titled) { $ok = $false }
      $out += "'$arg' -> '$(Get-Title $script:main)' selected=$sel"
      Stop-App $script:cur; Start-Sleep -Milliseconds 200
    }
    $opened = (Get-Explorers).Count - $before
    $out += "new Explorer windows=$opened"
    if ($opened -gt 0) { $ok = $false }
    if ($ok) { @('PASS', ($out -join '; ')) } else { @('FAIL', ($out -join '; ')) }
  } finally {
    Stop-App $script:cur; Start-Sleep -Milliseconds 200; Remove-Item $dir -Recurse -Force -ErrorAction SilentlyContinue
  }
}

# "Show in folder" (SHOpenFolderAndSelectItems) as other programs ask it. FILEBOX_FOLDER_HANDLER=1, read only for
# tests, makes the window answer as if filebox were the registered folder handler: it is listed in the shell's
# window list at its folder; one file, then three, end up selected; after WM_CLOSE nothing is listed there. The API is
# called only while that listing is this process's window: with none it would start the user's folder handler.
Run-Check 'show-in-folder' {
  $dir = Join-Path $env:TEMP "filebox-smoke-show-$PID"
  New-Item -ItemType Directory -Path $dir -Force | Out-Null
  foreach ($n in 'a.txt', 'b.txt', 'c.txt', 'd.txt') { Set-Content -Path (Join-Path $dir $n) -Value $n }
  try {
    $env:FILEBOX_FOLDER_HANDLER = '1'
    try { $up = Launch $dir } finally { Remove-Item Env:FILEBOX_FOLDER_HANDLER -ErrorAction SilentlyContinue }
    if (-not $up) { return @('FAIL', 'no window') }
    $list = Get-List $script:main
    $null = Wait-Until { (Get-Count $script:main) -eq 4 } 5000
    $listed = { [W]::ShownAt($dir) -eq $script:main }
    if (-not (Wait-Until $listed 5000)) { return @('FAIL', "not listed at its folder (listed: $([W]::ShownAt($dir)))") }
    $picked = { $rows = Get-RowNames $list; $sel = Get-SelectedRows $list; ($sel | ForEach-Object { [IO.Path]::GetFileNameWithoutExtension($rows[$_]) }) -join ',' }
    $out = @()
    foreach ($ask in @('b.txt'), @('a.txt', 'c.txt', 'd.txt')) {
      if (-not (& $listed)) { return @('FAIL', (($out + 'no longer listed') -join '; ')) }
      $want = ($ask | ForEach-Object { [IO.Path]::GetFileNameWithoutExtension($_) }) -join ','
      $sw = [Diagnostics.Stopwatch]::StartNew(); $hr = [W]::ShowItems($dir, [string[]]$ask); $ms = $sw.ElapsedMilliseconds
      $ok = Wait-Until { (& $picked) -eq $want } 3000
      $out += "asked $want hr=$hr in $ms ms, selected $(& $picked)"
      if (-not $ok -or $hr -ne 0) { return @('FAIL', ($out -join '; ')) }
    }
    # A rename being typed is dropped, not saved half done.
    $edit = [W]::SendMessage($list, 0x1076, [IntPtr]0, [IntPtr]::Zero)
    if ($edit -eq [IntPtr]::Zero) { return @('FAIL', (($out + 'no rename box') -join '; ')) }
    $null = [W]::SendText($edit, 0x0C, [IntPtr]::Zero, 'half.txt')
    $null = [W]::ShowItems($dir, [string[]]@('d.txt'))
    $ok = (Wait-Until { (& $picked) -eq 'd' } 3000) -and (Test-Path (Join-Path $dir 'a.txt')) -and -not (Test-Path (Join-Path $dir 'half.txt'))
    $out += "asked d while a rename was typed: selected $(& $picked), nothing renamed=$ok"
    if (-not $ok) { return @('FAIL', ($out -join '; ')) }
    $null = [W]::PostMessage($script:main, 0x10, [IntPtr]::Zero, [IntPtr]::Zero)
    $closed = $script:cur.WaitForExit(5000)
    $gone = [W]::ShownAt($dir) -eq [IntPtr]::Zero
    $out += "closed=$closed unlisted=$gone"
    if ($closed -and $gone) { @('PASS', ($out -join '; ')) } else { @('FAIL', ($out -join '; ')) }
  } finally {
    Stop-App $script:cur; Start-Sleep -Milliseconds 200; Remove-Item $dir -Recurse -Force -ErrorAction SilentlyContinue
  }
}

# Accessibility walk (#25): every focusable or interactive object must have a name. It reads MSAA (what UIA's MSAA
# proxy and screen readers get from these controls): the managed System.Windows.Automation client, called from this
# script, sees no control's children (#118, see $ManagedKids), so a walk through it passes on an empty tree.
# Excluded, by window class, with the reason:
$A11yExclude = @{
  'ScrollBar'        = 'native scroll bars: Windows names their parts, not the bar'
  'SHELLDLL_DefView' = 'the embedded Explorer view, for folders filebox cannot list'
  'DirectUIHWND'     = 'the inside of that Explorer view'
}
Add-Type -AssemblyName Accessibility
Add-Type -ReferencedAssemblies Accessibility @'
using System; using System.Runtime.InteropServices; using System.Collections.Generic; using Accessibility;
public static class Msaa {
  [DllImport("oleacc.dll")] static extern int AccessibleObjectFromWindow(IntPtr h, uint id, ref Guid iid, [MarshalAs(UnmanagedType.Interface)] out object o);
  [DllImport("oleacc.dll")] static extern int AccessibleChildren(IAccessible p, int start, int n, [Out] object[] kids, out int got);
  static string Name(IAccessible a, object id) { try { return a.get_accName(id) ?? ""; } catch { return ""; } }
  static int State(IAccessible a, object id) { try { return Convert.ToInt32(a.get_accState(id)); } catch { return 0; } }
  static int Role(IAccessible a, object id) { try { return Convert.ToInt32(a.get_accRole(id)); } catch { return 0; } }
  // Roles a user acts on: buttons, menu buttons, check and radio boxes, combo, list / tab / tree items, text, menu items.
  static readonly HashSet<int> Interactive = new HashSet<int> { 43, 57, 56, 44, 45, 46, 34, 37, 36, 42, 12, 25 };
  // The name of the window's own object.
  public static string Self(IntPtr h) {
    Guid g = new Guid("618736E0-3C3D-11CF-810C-00AA00389B71"); object o;
    if (AccessibleObjectFromWindow(h, 0xFFFFFFFC, ref g, out o) != 0 || o == null) return "";
    return Name((IAccessible)o, 0);
  }
  // "name | description | value" of each child of the window's own object (a list's rows).
  public static List<string> Rows(IntPtr h) {
    var rows = new List<string>();
    Guid g = new Guid("618736E0-3C3D-11CF-810C-00AA00389B71"); object o;
    if (AccessibleObjectFromWindow(h, 0xFFFFFFFC, ref g, out o) != 0 || o == null) return rows;
    var a = (IAccessible)o;
    int n = 0; try { n = a.accChildCount; } catch {}
    var kids = new object[Math.Min(n, 500)]; int got; AccessibleChildren(a, 0, kids.Length, kids, out got);
    for (int i = 0; i < got; i++) {
      var ka = kids[i] as IAccessible; object id = ka != null ? (object)0 : kids[i]; var owner = ka ?? a;
      string d = ""; try { d = owner.get_accDescription(id) ?? ""; } catch {}
      string v = ""; try { v = owner.get_accValue(id) ?? ""; } catch {}
      rows.Add(Name(owner, id) + " | " + d + " | " + v);
    }
    return rows;
  }
  // How many children of the window's own object are objects of their own (IAccessible), not child ids: NVDA reads a
  // position ("3 of 12") only from an object's IAccessible2, which a child id cannot have.
  public static int Objects(IntPtr h) {
    Guid g = new Guid("618736E0-3C3D-11CF-810C-00AA00389B71"); object o;
    if (AccessibleObjectFromWindow(h, 0xFFFFFFFC, ref g, out o) != 0 || o == null) return -1;
    var a = (IAccessible)o;
    int n = 0; try { n = a.accChildCount; } catch {}
    var kids = new object[Math.Min(n, 500)]; int got; AccessibleChildren(a, 0, kids.Length, kids, out got);
    int objects = 0; for (int i = 0; i < got; i++) if (kids[i] is IAccessible) objects++;
    return objects;
  }
  // "<what> role=<n>" for the window's own object and each visible child that is focusable or interactive and has no name.
  public static List<string> Unnamed(IntPtr h) {
    var bad = new List<string>();
    Guid g = new Guid("618736E0-3C3D-11CF-810C-00AA00389B71"); object o;
    if (AccessibleObjectFromWindow(h, 0xFFFFFFFC, ref g, out o) != 0 || o == null) return bad;
    var a = (IAccessible)o;
    if ((State(a, 0) & 0x100000) != 0 && Name(a, 0).Trim() == "") bad.Add("self role=" + Role(a, 0));
    int n = 0; try { n = a.accChildCount; } catch {}
    if (n == 0) return bad;
    var kids = new object[Math.Min(n, 2000)]; int got; AccessibleChildren(a, 0, kids.Length, kids, out got);
    for (int i = 0; i < got; i++) {
      var ka = kids[i] as IAccessible; object id = ka != null ? (object)0 : kids[i]; var owner = ka ?? a;
      int st = State(owner, id);
      if ((st & 0x8000) != 0) continue; // invisible
      if (((st & 0x100000) != 0 || Interactive.Contains(Role(owner, id))) && Name(owner, id).Trim() == "") bad.Add("child " + kids[i] + " role=" + Role(owner, id));
    }
    return bad;
  }
}
'@
# The unnamed objects under window `h`: its visible child windows and their MSAA children, one description each.
function Get-Unnamed($h) {
  $bad = @()
  $kids = New-Object System.Collections.Generic.List[IntPtr]
  $null = [W]::EnumChildWindows($h, { param($c, $l) $kids.Add($c); $true }, [IntPtr]::Zero)
  foreach ($c in $kids) {
    if (-not [W]::IsWindowVisible($c)) { continue }
    $sb = New-Object System.Text.StringBuilder 128; $null = [W]::GetClassName($c, $sb, 128); $cls = $sb.ToString()
    $skip = $A11yExclude.ContainsKey($cls)
    for ($p = [W]::GetAncestorParent($c); -not $skip -and $p -ne [IntPtr]::Zero -and $p -ne $h; $p = [W]::GetAncestorParent($p)) {
      $sb = New-Object System.Text.StringBuilder 128; $null = [W]::GetClassName($p, $sb, 128); $skip = $A11yExclude.ContainsKey($sb.ToString())
    }
    if ($skip) { continue }
    foreach ($b in [Msaa]::Unnamed($c)) { $bad += "$cls $b" }
  }
  $bad  # one line each down the pipeline; callers wrap it in @()
}

# Every window of ours stays inside its monitor's work area at the largest Windows text size (225 %, forced with
# FILEBOX_TEXT_SCALE so no Windows setting changes), and one whose content is larger scrolls to its last control.
Add-Type @"
using System; using System.Runtime.InteropServices; using System.Text;
public static class Fit {
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
  [StructLayout(LayoutKind.Sequential)] public struct MI { public int cb; public RECT mon; public RECT work; public uint flags; }
  [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] static extern bool GetClientRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] static extern IntPtr MonitorFromWindow(IntPtr h, uint f);
  [DllImport("user32.dll")] static extern bool GetMonitorInfo(IntPtr m, ref MI mi);
  [DllImport("user32.dll")] static extern int MapWindowPoints(IntPtr from, IntPtr to, ref RECT r, int n);
  [DllImport("user32.dll")] static extern IntPtr GetDlgItem(IntPtr h, int id);
  [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern int GetClassName(IntPtr h, StringBuilder s, int n);
  delegate bool Cb(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] static extern bool EnumWindows(Cb cb, IntPtr l);
  // A visible top-level window of process `pid` with class `cls`.
  public static IntPtr Top(uint pid, string cls) {
    IntPtr found = IntPtr.Zero;
    EnumWindows((h, l) => { uint p; GetWindowThreadProcessId(h, out p); var s = new StringBuilder(128); GetClassName(h, s, 128); if (p == pid && IsWindowVisible(h) && s.ToString() == cls) { found = h; return false; } return true; }, IntPtr.Zero);
    return found;
  }
  // "" when the window lies inside its monitor's work area, else the two rectangles.
  public static string Outside(IntPtr h) {
    RECT r; GetWindowRect(h, out r); var mi = new MI(); mi.cb = Marshal.SizeOf(typeof(MI)); GetMonitorInfo(MonitorFromWindow(h, 2), ref mi);
    bool inside = r.L >= mi.work.L && r.T >= mi.work.T && r.R <= mi.work.R && r.B <= mi.work.B;
    return inside ? "" : String.Format("({0},{1})-({2},{3}) outside ({4},{5})-({6},{7})", r.L, r.T, r.R, r.B, mi.work.L, mi.work.T, mi.work.R, mi.work.B);
  }
  // Whether all of dialog control `id` shows in the dialog's client area.
  public static bool Shown(IntPtr dlg, int id) {
    RECT r, c; IntPtr ch = GetDlgItem(dlg, id); if (ch == IntPtr.Zero) return false;
    GetWindowRect(ch, out r); MapWindowPoints(IntPtr.Zero, dlg, ref r, 2); GetClientRect(dlg, out c);
    return Math.Min(r.L, r.R) >= 0 && r.T >= 0 && Math.Max(r.L, r.R) <= c.R && r.B <= c.B;
  }
}
"@
Run-Check 'fit' {
  $env:FILEBOX_TEXT_SCALE = '225'
  try { $up = Launch-Fresh 'C:\Windows\Web' } finally { Remove-Item Env:FILEBOX_TEXT_SCALE -ErrorAction SilentlyContinue }
  try {
    if (-not $up) { return @('FAIL', 'no main window within 5 s') }
    Start-Sleep -Milliseconds 800
    $bad = @(); $seen = @()
    # CMD_FOLDER_OPTIONS 52, CMD_CONNECT 17, CMD_PALETTE 14; OK is control 1 in the two dialogs.
    foreach ($w in @(@{ cmd = 52; cls = 'FileboxFolderOptions'; ok = 1 }, @{ cmd = 17; cls = 'FileboxConnect'; ok = 1 }, @{ cmd = 14; cls = 'FileboxPalette'; ok = 0 })) {
      $null = Send-Command $w.cmd
      $script:dlg = [IntPtr]::Zero
      $null = Wait-Until { $script:dlg = [Fit]::Top([uint32]$script:cur.Id, $w.cls); $script:dlg -ne [IntPtr]::Zero } 5000
      if ($script:dlg -eq [IntPtr]::Zero) { $bad += "$($w.cls) did not open"; continue }
      Start-Sleep -Milliseconds 400
      $out = [Fit]::Outside($script:dlg)
      if ($out) { $bad += "$($w.cls) $out" }
      if ($w.ok) {
        $before = [Fit]::Shown($script:dlg, $w.ok)
        # WM_VSCROLL SB_BOTTOM and WM_HSCROLL SB_RIGHT: the end of the content, where OK is.
        $null = [W]::SendMessage($script:dlg, 0x115, [IntPtr]7, [IntPtr]::Zero); $null = [W]::SendMessage($script:dlg, 0x114, [IntPtr]7, [IntPtr]::Zero)
        Start-Sleep -Milliseconds 200
        if (-not [Fit]::Shown($script:dlg, $w.ok)) { $bad += "$($w.cls): OK is not reachable by scrolling" }
        $seen += "$($w.cls) (OK in view at once: $before)"
      } else { $seen += $w.cls }
      # WM_CLOSE; the palette closes on the command that opened it.
      $null = [W]::PostMessage($script:dlg, 0x10, [IntPtr]::Zero, [IntPtr]::Zero)
      if (-not $w.ok) { $null = Send-Command $w.cmd }
      $null = Wait-Until { [Fit]::Top([uint32]$script:cur.Id, $w.cls) -eq [IntPtr]::Zero } 3000
    }
    # Tags and note (CMD_TAGS 115) needs a selection: the first row.
    $list = Get-List $script:main
    $first = @(Get-RowNames $list)[0]
    Select-Rows $list @($first) $first
    $null = Send-Command 115
    $script:dlg = [IntPtr]::Zero
    $null = Wait-Until { $script:dlg = [Fit]::Top([uint32]$script:cur.Id, 'FileboxTagsNote'); $script:dlg -ne [IntPtr]::Zero } 5000
    if ($script:dlg -eq [IntPtr]::Zero) { $bad += "FileboxTagsNote did not open on '$first'" } else {
      Start-Sleep -Milliseconds 400
      $out = [Fit]::Outside($script:dlg)
      if ($out) { $bad += "FileboxTagsNote $out" }
      $before = [Fit]::Shown($script:dlg, 1)
      $null = [W]::SendMessage($script:dlg, 0x115, [IntPtr]7, [IntPtr]::Zero); $null = [W]::SendMessage($script:dlg, 0x114, [IntPtr]7, [IntPtr]::Zero)
      Start-Sleep -Milliseconds 200
      if (-not [Fit]::Shown($script:dlg, 1)) { $bad += 'FileboxTagsNote: Save is not reachable by scrolling' }
      $seen += "FileboxTagsNote (Save in view at once: $before)"
      $null = [W]::PostMessage($script:dlg, 0x10, [IntPtr]::Zero, [IntPtr]::Zero)
      $null = Wait-Until { [Fit]::Top([uint32]$script:cur.Id, 'FileboxTagsNote') -eq [IntPtr]::Zero } 3000
    }
    # Sync (CMD_SYNC 121) needs dual pane (F9, CMD_DUAL_PANE 101): both panes on one folder, so it says why it cannot.
    $null = Send-Command 101
    $null = Wait-Until { [W]::IsWindowVisible([W]::GetDlgItem($script:main, 1101)) } 5000
    $null = Send-Command 121
    $script:dlg = [IntPtr]::Zero
    $null = Wait-Until { $script:dlg = [Fit]::Top([uint32]$script:cur.Id, 'FileboxSync'); $script:dlg -ne [IntPtr]::Zero } 5000
    if ($script:dlg -eq [IntPtr]::Zero) { $bad += 'FileboxSync did not open' } else {
      Start-Sleep -Milliseconds 400
      $out = [Fit]::Outside($script:dlg)
      if ($out) { $bad += "FileboxSync $out" }
      $before = [Fit]::Shown($script:dlg, 2)
      $null = [W]::SendMessage($script:dlg, 0x115, [IntPtr]7, [IntPtr]::Zero); $null = [W]::SendMessage($script:dlg, 0x114, [IntPtr]7, [IntPtr]::Zero)
      Start-Sleep -Milliseconds 200
      if (-not [Fit]::Shown($script:dlg, 2)) { $bad += 'FileboxSync: Cancel is not reachable by scrolling' }
      $seen += "FileboxSync (Cancel in view at once: $before)"
      $null = [W]::PostMessage($script:dlg, 0x10, [IntPtr]::Zero, [IntPtr]::Zero)
      $null = Wait-Until { [Fit]::Top([uint32]$script:cur.Id, 'FileboxSync') -eq [IntPtr]::Zero } 3000
    }
    if ($bad.Count) { return @('FAIL', ($bad -join '; ')) }
    @('PASS', ('at Text size 225 % inside the work area: ' + ($seen -join ', ')))
  } finally { Remove-Fresh }
}

# This PC as Explorer shows it: Tiles in groups, the drives and no user folders, and the free space of C: in the
# accessible text of its row, within 1 GB of what the system says.
function ConvertFrom-Size($n, $unit) { [double]($n -replace ',', '.') * [Math]::Pow(1024, @('B', 'KB', 'MB', 'GB', 'TB').IndexOf($unit)) }
Run-Check 'this-pc' {
  try {
    if (-not (Launch-Fresh 'shell:MyComputerFolder')) { return @('FAIL', 'no main window within 5 s') }
    $list = Get-List $script:main
    $null = Wait-Until { (Get-Count $script:main) -ge 1 } 5000
    $view = [int][W]::SendMessage($list, 0x108F, [IntPtr]::Zero, [IntPtr]::Zero)  # LVM_GETVIEW: 4 is tiles
    $groups = [int][W]::SendMessage($list, 0x1098, [IntPtr]::Zero, [IntPtr]::Zero)  # LVM_GETGROUPCOUNT
    $names = Get-RowNames $list
    $c = @($names | Where-Object { $_ -match '\(C:\)' })
    # The user folders by the names this Windows gives them (Documentos, Descargas...).
    $sh = New-Object -ComObject Shell.Application
    $known = @('Personal', 'My Music', 'My Pictures', 'My Video', 'Downloads', 'Desktop' | ForEach-Object { $sh.NameSpace("shell:$_").Self.Name } | Where-Object { $_ })
    $user = @($names | Where-Object { $known -contains $_ })
    $drive = [IO.DriveInfo]'C'
    $re = '([\d.,]+)\s*(B|KB|MB|GB|TB)\s+free of\s+([\d.,]+)\s*(B|KB|MB|GB|TB)'
    $row = ''
    $null = Wait-Until { $script:row = @([Msaa]::Rows($list) | Where-Object { $_ -match '\(C:\)' -and $_ -match $re })[0]; [bool]$script:row } 6000
    $text = [string]$script:row
    $d = "view=$view groups=$groups rows=$($names.Count) C: rows=$($c.Count) user folders=$($user.Count); C: reads '$text'"
    if (-not $text -or $text -notmatch $re) { return @('FAIL', $d) }
    $free = ConvertFrom-Size $Matches[1] $Matches[2]; $total = ConvertFrom-Size $Matches[3] $Matches[4]
    $d += "; free $([Math]::Round($free / 1GB, 1)) GB vs $([Math]::Round($drive.TotalFreeSpace / 1GB, 1)) GB, total $([Math]::Round($total / 1GB, 1)) GB vs $([Math]::Round($drive.TotalSize / 1GB, 1)) GB"
    # The app leaves out This PC's NameSpace folders marked HiddenByDefault (folder.rs); Windows 11 marks the user
    # folders, the Windows 10 generation lists them.
    $ns = 'SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\MyComputer\NameSpace'
    $hides = @(foreach ($r in 'HKLM:', 'HKCU:') { Get-ChildItem "$r\$ns" -ErrorAction SilentlyContinue | Where-Object { $_.GetValue('HiddenByDefault') -eq 1 } }).Count -gt 0
    $userOk = if ($hides) { $user.Count -eq 0 } else { $user.Count -gt 0 }
    if ($view -eq 4 -and $groups -ge 1 -and $text -notmatch ':\s*;' -and $c.Count -eq 1 -and $userOk -and [Math]::Abs($free - $drive.TotalFreeSpace) -lt 1GB -and [Math]::Abs($total - $drive.TotalSize) -lt 1GB) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh }
}

# Network keeps the window answering while its devices are collected (a WM_NULL every 100 ms for 10 s, the slowest
# answer under 300 ms), and says it is searching. A PC with no devices passes too.
Run-Check 'network' {
  try {
    if (-not (Launch-Fresh 'shell:NetworkPlacesFolder')) { return @('FAIL', 'no main window within 5 s') }
    $worst = 0; $searching = $false; $sw = [Diagnostics.Stopwatch]::StartNew(); $n = 0
    while ($sw.ElapsedMilliseconds -lt 10000) {
      $one = [Diagnostics.Stopwatch]::StartNew(); $null = [W]::SendMessage($script:main, 0, [IntPtr]::Zero, [IntPtr]::Zero); $worst = [Math]::Max($worst, $one.ElapsedMilliseconds); $n++
      if (-not $searching -and (Get-Status) -match 'Searching for devices') { $searching = $true }
      Start-Sleep -Milliseconds 100
    }
    $d = "$n pings, slowest $worst ms; status says searching=$searching; $(Get-Count $script:main) items; status '$(Get-Status)'"
    if ($worst -lt 300 -and ($searching -or (Get-Status) -match 'No devices found')) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh }
}

# A share whose host does not exist keeps the window answering (a WM_NULL every 100 ms, each answered within 300 ms)
# until Windows gives up, then says it cannot open it; a reachable share and a drive letter mapped to it list their
# items. Only on a CI runner, and not even listed elsewhere: an unknown host name is broadcast on the local network,
# where a poisoner could answer and get an NTLM login, and mapping a drive changes the machine.
if ($env:GITHUB_ACTIONS -eq 'true') { Run-Check 'network-places' {
  $letter = $null
  try {
    if (-not (Launch-Fresh $env:TEMP)) { return @('FAIL', 'no main window within 5 s') }
    $box = { [W]::VisibleOfProcess([uint32]$script:cur.Id, '#32770') }
    Go-Address '\\filebox-smoke-no-such-host\share'
    $worst = 0; $n = 0; $text = ''; $sw = [Diagnostics.Stopwatch]::StartNew()
    while ($sw.ElapsedMilliseconds -lt 30000) {
      # With a time limit (SMTO_ABORTIFHUNG): a window that stopped answering fails the check at once, before any
      # other send could hang on it.
      $one = [Diagnostics.Stopwatch]::StartNew(); $r = [IntPtr]::Zero
      if ([W]::SendMessageTimeout($script:main, 0, [IntPtr]::Zero, [IntPtr]::Zero, 2, 300, [ref]$r) -eq [IntPtr]::Zero) { return @('FAIL', "the window did not answer within 300 ms (ping $($n + 1), $($sw.ElapsedMilliseconds) ms after the address was entered)") }
      $worst = [Math]::Max($worst, $one.ElapsedMilliseconds); $n++
      $dlg = & $box
      if ($dlg -ne [IntPtr]::Zero) { $text = (Box-Text $dlg).Trim(); $null = [W]::PostMessage($dlg, 0x10, [IntPtr]::Zero, [IntPtr]::Zero); break }  # WM_CLOSE: an OK-only box has no IDOK
      Start-Sleep -Milliseconds 100
    }
    $after = $sw.ElapsedMilliseconds
    $null = Wait-Until { (& $box) -eq [IntPtr]::Zero } 3000
    $status = Get-Status
    $d = "unreachable share: $n pings, slowest $worst ms, error after $after ms '$($text -replace '\s+', ' ')', status then '$status'"
    $ok = $worst -lt 300 -and $text -match 'Cannot open' -and $status -notmatch 'Loading'
    # Lists the place, or says what the app said instead.
    $go = { param($path, $leaf)
      Go-Address $path
      $null = Wait-Until { (& $box) -ne [IntPtr]::Zero -or ((Get-Count $script:main) -gt 0 -and (Get-Title $script:main) -eq "$leaf") } 15000
      $b = & $box
      if ($b -ne [IntPtr]::Zero) { $said = (Box-Text $b).Trim() -replace '\s+', ' '; $null = [W]::PostMessage($b, 0x10, [IntPtr]::Zero, [IntPtr]::Zero); $null = Wait-Until { (& $box) -eq [IntPtr]::Zero } 3000; return "box '$said'" }
      if ((Get-Count $script:main) -gt 0 -and (Get-Title $script:main) -eq "$leaf") { 'listed' } else { "not listed ($(Get-Count $script:main) items, '$(Get-Title $script:main)', status '$(Get-Status)', window enabled=$([W]::IsWindowEnabled($script:main)))" }
    }
    $share = & $go '\\localhost\C$\Windows' 'Windows'
    $used = @(Get-PSDrive -PSProvider FileSystem | ForEach-Object Name)
    $free = @([char[]]'ZYXWVUTSRQPONMLKJIHGFED' | ForEach-Object { "$_" } | Where-Object { $used -notcontains $_ })[0]
    $net = (cmd /c "net use ${free}: \\localhost\C$ /persistent:no 2>&1" | Out-String).Trim() -replace '\s+', ' '
    # Only a letter this check mapped is unmapped at the end.
    if ($LASTEXITCODE -eq 0) { $letter = $free }
    $mapped = if ($letter) { & $go "${letter}:\Windows\System32" 'System32' } else { 'not mapped' }
    $d += "; \\localhost\C$\Windows: $share; net use ${free}: '$net'; ${free}:\Windows\System32: $mapped"
    $ok = $ok -and $share -eq 'listed' -and $mapped -eq 'listed'
    if ($ok) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh; if ($letter) { $null = cmd /c "net use ${letter}: /delete /y 2>&1" } }
} }

# A share that does not answer: within a second the tab says it is loading, shows none of the old folder's rows and the
# nav bar's Refresh gives its place to Stop; Esc gives the wait up, the tab is back on its folder with its rows, and no
# error box comes when Windows gives up. Three more waits given up (Esc, the Stop button, Esc), then a local folder,
# then one more wait given up with Esc and nothing after it: when Windows gives up (43 s on the 1.2.1 exe, which then
# shows its error box) the folder is still shown and no box comes. The address is TEST-NET-1 (RFC 5737): no host has
# it, and an address is not looked up on the network, so nothing can answer and no login is sent.
# A loopback FTP server that never answers: it takes the connection and says nothing, so a load of it waits until it
# is given up or the listener stops (then it fails at once). Port in .LocalEndpoint.Port; .Stop() when done.
function Start-SilentServer { $l = New-Object System.Net.Sockets.TcpListener ([Net.IPAddress]::Loopback, 0); $l.Start(); $l }

Run-Check 'network-wait' {
  # A load that does not answer says so after a second, with Stop in Refresh's place. Esc in the list, the Stop button,
  # Esc in the sidebar, in the address bar and in the folder tree each give it up: each time the folder shown before is back at once
  # (title, rows), Refresh is back and Stop gone, before anything else happens. A later folder lands, and the answers that come late (the server stops)
  # neither show an error nor move the tab.
  $dir = Join-Path $env:TEMP "filebox-smoke-wait-$PID"
  New-Item -ItemType Directory -Path (Join-Path $dir 'sub') -Force | Out-Null
  foreach ($n in 'a', 'b') { Set-Content -Path (Join-Path $dir "$n.txt") -Value $n }
  Set-Content -Path (Join-Path $dir 'sub\c.txt') -Value 'c'
  $silent = Start-SilentServer
  try {
    if (-not (Launch-Fresh $dir)) { return @('FAIL', 'no main window within 5 s') }
    if (-not (Wait-Until { (Get-Count $script:main) -eq 3 } 5000)) { return @('FAIL', "the folder did not list: $(Get-Count $script:main) rows") }
    $title = Get-Title $script:main
    $nav = [W]::ChildAnswering($script:main, 'FileboxToolbar', 0x8044, 1)
    $box = { [W]::VisibleOfProcess([uint32]$script:cur.Id, '#32770') }
    $far = "ftp://127.0.0.1:$($silent.LocalEndpoint.Port)/"
    $restored = { (Get-Title $script:main) -eq $title -and (Get-Count $script:main) -eq 3 -and (Get-Status) -notmatch 'Loading' -and (Get-ButtonState $nav 4) -ge 0 -and (Get-ButtonState $nav 85) -eq -1 }
    $out = [ordered]@{}
    $ok = $true
    foreach ($how in 'esc', 'stop', 'sidebar', 'address', 'tree') {
      if ($how -eq 'tree') {
        # More > Folder tree puts the tree in the sidebar's place.
        $null = Send-Command 30
        if (-not (Wait-Until { [W]::FindDescendant($script:main, 'SysTreeView32') -ne [IntPtr]::Zero } 3000)) { return @('FAIL', 'the folder tree did not show') }
      }
      Go-Address $far
      $slow = Wait-Until { (Get-Status) -match 'Esc' -and (Get-ButtonState $nav 85) -ge 0 -and (Get-ButtonState $nav 4) -eq -1 -and (Get-Count $script:main) -eq 0 } 3000
      $during = "status '$(Get-Status)', Stop shown $((Get-ButtonState $nav 85) -ge 0)"
      switch ($how) {
        'stop' { Click-Button $nav 85 }
        'sidebar' { $null = [W]::PostMessage((Get-Sidebar), 0x100, [IntPtr]0x1B, [IntPtr]::Zero) }
        'address' { $null = Send-Command 5; Start-Sleep -Milliseconds 300; $null = [W]::PostMessage([W]::GetDlgItem($script:main, 100), 0x100, [IntPtr]0x1B, [IntPtr]::Zero) }
        'tree' { $null = [W]::PostMessage([W]::FindDescendant($script:main, 'SysTreeView32'), 0x100, [IntPtr]0x1B, [IntPtr]::Zero) }
        default { $null = [W]::PostMessage((Get-List $script:main), 0x100, [IntPtr]0x1B, [IntPtr]::Zero) }
      }
      $back = Wait-Until $restored 1500
      $out["$($out.Count + 1) $how"] = "slow line and Stop: $slow ($during); then back: $back ('$(Get-Title $script:main)', $(Get-Count $script:main) rows, Refresh $((Get-ButtonState $nav 4) -ge 0))"
      $ok = $ok -and $slow -and $back
    }
    Go-Address (Join-Path $dir 'sub')
    $landed = Wait-Until { (Get-Title $script:main) -eq 'sub' -and (Get-Count $script:main) -eq 1 } 5000
    # The late answers: the server stops, the loads given up fail at once.
    $silent.Stop(); $silent = $null
    $sw = [Diagnostics.Stopwatch]::StartNew(); $quiet = $true
    while ($sw.ElapsedMilliseconds -lt 5000) { if ((& $box) -ne [IntPtr]::Zero) { $quiet = $false; break }; Start-Sleep -Milliseconds 250 }
    $said = if ($quiet) { 'no error box' } else { $t = (Box-Text (& $box)).Trim() -replace '\s+', ' '; $null = [W]::PostMessage((& $box), 0x10, [IntPtr]::Zero, [IntPtr]::Zero); "error box '$t'" }
    $still = (Get-Title $script:main) -eq 'sub' -and (Get-Count $script:main) -eq 1
    $d = (($out.GetEnumerator() | ForEach-Object { "$($_.Key): $($_.Value)" }) -join '; ') + "; sub landed $landed; after the server stopped: $said, '$(Get-Title $script:main)', $(Get-Count $script:main) rows"
    if ($ok -and $landed -and $quiet -and $still) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { if ($silent) { $silent.Stop() }; Remove-Fresh; Remove-Item $dir -Recurse -Force -ErrorAction SilentlyContinue }
}

Run-Check 'network-wait-first' {
  # A new window's first load has no folder to go back to, so Esc cannot stop it: after a second the status line names
  # the place without "Esc to stop", no Stop button shows, and Esc changes nothing.
  $silent = Start-SilentServer
  try {
    if (-not (Launch-Fresh "ftp://127.0.0.1:$($silent.LocalEndpoint.Port)/")) { return @('FAIL', 'no main window within 5 s') }
    $nav = [W]::ChildAnswering($script:main, 'FileboxToolbar', 0x8044, 1)
    $null = Wait-Until { (Get-Status) -match '127\.0\.0\.1' } 3000
    $line = Get-Status
    $stop = (Get-ButtonState $nav 85) -ge 0
    $null = [W]::PostMessage((Get-List $script:main), 0x100, [IntPtr]0x1B, [IntPtr]::Zero); Start-Sleep -Milliseconds 500
    $after = Get-Status
    $d = "status '$line', Stop shown $stop; after Esc '$after'"
    if ($line -match '127\.0\.0\.1' -and $line -notmatch 'Esc' -and -not $stop -and $after -eq $line) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { $silent.Stop(); Remove-Fresh }
}

Run-Check 'history-stop' {
  # root, docs, out; then Back, Back and Stop sent together: the tab stays on out, and Back goes to docs, then root.
  $root = Join-Path $env:TEMP "filebox-smoke-history-stop-$PID"
  New-Item -ItemType Directory -Path (Join-Path $root 'docs\out') -Force | Out-Null
  try {
    if (-not (Launch-Fresh $root)) { return @('FAIL', 'no main window within 5 s') }
    $leaf = Split-Path $root -Leaf
    Go-Address (Join-Path $root 'docs'); $null = Wait-Until { (Get-Title $script:main) -eq 'docs' } 4000
    Go-Address (Join-Path $root 'docs\out'); $null = Wait-Until { (Get-Title $script:main) -eq 'out' } 4000
    $at = Get-Title $script:main
    foreach ($c in 1, 1, 85) { $null = Send-Command $c }
    Start-Sleep -Milliseconds 1500
    $stayed = Get-Title $script:main
    $null = Send-Command 1; $null = Wait-Until { (Get-Title $script:main) -ne $stayed } 4000; Start-Sleep -Milliseconds 300
    $first = Get-Title $script:main
    $null = Send-Command 1; $null = Wait-Until { (Get-Title $script:main) -ne $first } 4000; Start-Sleep -Milliseconds 300
    $second = Get-Title $script:main
    $d = "on '$at'; after Back, Back, Stop: '$stayed'; Back: '$first'; Back: '$second'"
    if ($at -eq 'out' -and $stayed -eq $at -and $first -eq 'docs' -and $second -eq "$leaf") { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh; Remove-Item $root -Recurse -Force -ErrorAction SilentlyContinue }
}

Run-Check 'accessibility' {
  $dir = Join-Path $env:TEMP "filebox-smoke-a11y-$PID"
  New-Item -ItemType Directory -Path (Join-Path $dir 'sub') -Force | Out-Null
  Set-Content -Path (Join-Path $dir 'a.txt') -Value 'filebox accessibility smoke'
  try {
    # Home: tiles, recent rows, sidebar, tabs, toolbars.
    if (-not (Launch-Fresh $HomeStart)) { return @('FAIL', 'no main window within 5 s (Home)') }
    $null = Wait-Until { $hp = Get-HomePage; $hp -ne [IntPtr]::Zero -and [W]::IsWindowVisible($hp) } 4000
    Start-Sleep -Milliseconds 500
    $bad = @(Get-Unnamed $script:main | ForEach-Object { "Home: $_" })
    Remove-Fresh
    # A folder: rows, crumbs, and the preview pane (CMD_TOGGLE_PREVIEW) showing a.txt, selected with End.
    if (-not (Launch-Fresh $dir)) { return @('FAIL', 'no main window within 5 s (folder)') }
    $null = Wait-Until { (Get-Count $script:main) -eq 2 } 4000
    $null = Send-Command 24
    $null = [W]::PostMessage((Get-List $script:main), 0x100, [IntPtr]0x23, [IntPtr]::Zero)
    Start-Sleep -Milliseconds 800
    $bad += @(Get-Unnamed $script:main | ForEach-Object { "folder: $_" })
    if ($bad.Count -eq 0) { @('PASS', 'every on-screen focusable or interactive MSAA object has a name (Home; a folder with the preview pane)') }
    else { @('FAIL', "$($bad.Count) unnamed: $($bad -join '; ')") }
  } finally { Remove-Fresh; Remove-Item $dir -Recurse -Force -ErrorAction SilentlyContinue }
}

# Rename several (Shift+F2, CMD_RENAME_SEVERAL 86) on three of six files: a pattern and two digits typed into its
# fields (WM_SETTEXT) show each old name beside its new one in the preview before anything moves; OK renames the three
# and keeps them selected, one Ctrl+Z puts every name back. More offers it with two items selected and not with one,
# and the palette's row for it opens it. Numbering 1.txt and 2.txt from 2 down swaps their names through temporary
# ones, and one Ctrl+Z swaps them back. A pattern that gives all three the same name greys OK, says why on each row,
# and OK sent anyway renames nothing. Every control of the dialog has a name for a screen reader. At 225 % text it
# stays inside the work area and Rename can be scrolled to.
Run-Check 'rename-several' {
  $dir = Join-Path $env:TEMP "filebox-smoke-several-$PID"
  Remove-Item $dir -Recurse -Force -ErrorAction SilentlyContinue
  New-Item -ItemType Directory -Path $dir -Force | Out-Null
  $files = '1.txt', '2.txt', 'a.txt', 'b.txt', 'c.txt', 'keep.md'
  foreach ($f in $files) { [IO.File]::WriteAllText((Join-Path $dir $f), $f) }
  $before = @{}; foreach ($f in $files) { $before[$f] = $f }
  $open = {
    $null = Send-Command 86
    $script:dlg = [IntPtr]::Zero
    $null = Wait-Until { $script:dlg = [W]::VisibleOfProcess([uint32]$script:cur.Id, 'FileboxRenameSeveral'); $script:dlg -ne [IntPtr]::Zero } 3000
    $script:dlg
  }
  $set = { param($id, $text) $null = [W]::SendText([W]::GetDlgItem($script:dlg, $id), 0x0C, [IntPtr]::Zero, $text) }
  $rows = { param($col) $l = [W]::GetDlgItem($script:dlg, 330); $n = [int][W]::SendMessage($l, 0x1004, [IntPtr]::Zero, [IntPtr]::Zero); , @(for ($i = 0; $i -lt $n; $i++) { [W]::SubText($l, $i, $col) }) }
  $gone = { Wait-Until { [W]::VisibleOfProcess([uint32]$script:cur.Id, 'FileboxRenameSeveral') -eq [IntPtr]::Zero } 3000 }
  try {
    if (-not (Launch-Fresh $dir)) { return @('FAIL', 'no main window within 5 s') }
    $list = Get-List $script:main
    if (-not (Wait-Until { (Get-Count $script:main) -eq $files.Count } 4000)) { return @('FAIL', "count=$(Get-Count $script:main), want $($files.Count)") }
    Select-Rows $list @('a.txt', 'b.txt', 'c.txt') 'a.txt'
    if ((& $open) -eq [IntPtr]::Zero) { return @('FAIL', "Rename several opened no dialog with $((Get-SelectedRows $list).Count) files selected (main enabled=$([W]::IsWindowEnabled($script:main)), a box=$([W]::VisibleOfProcess([uint32]$script:cur.Id, '#32770')), alive=$(-not $script:cur.HasExited))") }
    $unnamed = @(Get-Unnamed $script:dlg)
    & $set 301 'x{n}'
    & $set 304 '2'
    Start-Sleep -Milliseconds 300
    $old = (& $rows 0) -join ','; $new = (& $rows 1) -join ','
    $still = Test-Contents (Get-Contents $dir) $before
    $okOn = [W]::IsWindowEnabled([W]::GetDlgItem($script:dlg, 1))
    $null = [W]::PostMessage($script:dlg, 0x111, [IntPtr]1, [IntPtr]::Zero)
    $closed = & $gone
    $want = @{ '1.txt' = '1.txt'; '2.txt' = '2.txt'; 'x01.txt' = 'a.txt'; 'x02.txt' = 'b.txt'; 'x03.txt' = 'c.txt'; 'keep.md' = 'keep.md' }
    $renamed = Wait-Until { Test-Contents (Get-Contents $dir) $want } 5000
    $after = Get-Contents $dir
    $sel = Wait-Until { $r = Get-RowNames $list; $s = @(Get-SelectedRows $list | ForEach-Object { $r[$_] }); ($s -join ',') -eq 'x01.txt,x02.txt,x03.txt' } 3000
    $null = Send-Command 63
    $undone = Wait-Until { Test-Contents (Get-Contents $dir) $before } 5000
    $d = "preview old=[$old] new=[$new], nothing moved before OK=$still, OK enabled=$okOn; OK -> closed=$closed, $(Show-Contents $after), new names selected=$sel; one Ctrl+Z -> $(Show-Contents (Get-Contents $dir)); unnamed: $($unnamed -join '; ')"
    if (-not ($old -eq 'a.txt,b.txt,c.txt' -and $new -eq 'x01.txt,x02.txt,x03.txt' -and $still -and $okOn -and $renamed -and $sel -and $undone -and $unnamed.Count -eq 0)) { return @('FAIL', $d) }
    # More offers it with two or more selected, not with one; the palette's row for it opens the dialog.
    $null = Wait-Until { (Get-RowNames $list) -contains 'a.txt' } 3000
    $bar = Get-CmdBar
    $more = { Click-Button $bar 18; $null = Wait-Menu 2000; $e = @([W]::MenuEntries($script:menu) | ForEach-Object { $_.TrimStart('*') }); Close-Menu; , $e }
    Select-Rows $list @('a.txt', 'b.txt') 'a.txt'
    $offered = (& $more) -contains 'Rename several...'
    Select-Rows $list @('a.txt') 'a.txt'
    $single = (& $more) -contains 'Rename several...'
    Select-Rows $list @('a.txt', 'b.txt') 'a.txt'
    $null = Send-Command 14
    $script:pal = [IntPtr]::Zero
    $null = Wait-Until { $script:pal = [Fit]::Top([uint32]$script:cur.Id, 'FileboxPalette'); $script:pal -ne [IntPtr]::Zero } 5000
    $null = [W]::PostMessage([W]::GetDlgItem($script:pal, 1), 0x100, [IntPtr]0x0D, [IntPtr]::Zero)
    $script:dlg = [IntPtr]::Zero
    $fromPalette = Wait-Until { $script:dlg = [W]::VisibleOfProcess([uint32]$script:cur.Id, 'FileboxRenameSeveral'); $script:dlg -ne [IntPtr]::Zero } 3000
    if ($fromPalette) { $null = [W]::PostMessage($script:dlg, 0x10, [IntPtr]::Zero, [IntPtr]::Zero); $null = & $gone }
    $d += "; More offers it with 2 selected=$offered, with 1=$single; the palette's first row opened it=$fromPalette"
    if (-not ($offered -and -not $single -and $fromPalette)) { return @('FAIL', $d) }
    # A swap: 1.txt and 2.txt numbered from 2 down.
    Select-Rows $list @('1.txt', '2.txt') '1.txt'
    $null = & $open
    & $set 301 '{n}'; & $set 302 '2'; & $set 303 '-1'
    Start-Sleep -Milliseconds 300
    $swapNew = (& $rows 1) -join ','
    $null = [W]::PostMessage($script:dlg, 0x111, [IntPtr]1, [IntPtr]::Zero)
    $null = & $gone
    $swap = @{} + $before; $swap["1.txt"] = "2.txt"; $swap["2.txt"] = "1.txt"
    $swapped = Wait-Until { Test-Contents (Get-Contents $dir) $swap } 5000
    $swapAfter = Get-Contents $dir
    $null = Send-Command 63
    $back = Wait-Until { Test-Contents (Get-Contents $dir) $before } 5000
    $d += "; swap preview [$swapNew] -> swapped=$swapped $(Show-Contents $swapAfter), Ctrl+Z -> back=$back"
    if (-not ($swapNew -eq '2.txt,1.txt' -and $swapped -and $back)) { return @('FAIL', $d) }
    # Three files to one name: OK greyed, each row says why, Enter (IDOK) renames nothing.
    $null = Wait-Until { (Get-RowNames $list) -contains 'a.txt' } 3000
    Select-Rows $list @('a.txt', 'b.txt', 'c.txt') 'a.txt'
    $null = & $open
    & $set 301 'same'
    Start-Sleep -Milliseconds 300
    $why = (& $rows 2) -join ','
    $blocked = -not [W]::IsWindowEnabled([W]::GetDlgItem($script:dlg, 1))
    $null = [W]::PostMessage($script:dlg, 0x111, [IntPtr]1, [IntPtr]::Zero)
    Start-Sleep -Milliseconds 500
    $stays = [W]::VisibleOfProcess([uint32]$script:cur.Id, 'FileboxRenameSeveral') -ne [IntPtr]::Zero
    $null = [W]::PostMessage($script:dlg, 0x10, [IntPtr]::Zero, [IntPtr]::Zero)
    $null = & $gone
    Start-Sleep -Milliseconds 300
    $kept = Test-Contents (Get-Contents $dir) $before
    $d += "; 'same' x3: OK greyed=$blocked, problems [$why], OK ignored (dialog stays)=$stays, files kept=$kept"
    if (-not ($blocked -and $stays -and $kept -and @($why -split ',' | Where-Object { $_ -eq '' }).Count -eq 0)) { return @('FAIL', $d) }
    # At 225 % text (FILEBOX_TEXT_SCALE): inside the work area, and Rename reachable by scrolling.
    Remove-Fresh
    $env:FILEBOX_TEXT_SCALE = '225'
    try { $up = Launch-Fresh $dir } finally { Remove-Item Env:FILEBOX_TEXT_SCALE -ErrorAction SilentlyContinue }
    if (-not $up) { return @('FAIL', "$d; no main window at 225 %") }
    $list = Get-List $script:main
    $null = Wait-Until { (Get-Count $script:main) -eq $files.Count } 4000
    Select-Rows $list @('a.txt', 'b.txt') 'a.txt'
    $null = & $open
    Start-Sleep -Milliseconds 400
    $out = if ($script:dlg -ne [IntPtr]::Zero) { [Fit]::Outside($script:dlg) } else { 'no dialog' }
    $null = [W]::SendMessage($script:dlg, 0x115, [IntPtr]7, [IntPtr]::Zero); $null = [W]::SendMessage($script:dlg, 0x114, [IntPtr]7, [IntPtr]::Zero)
    Start-Sleep -Milliseconds 200
    $reach = [Fit]::Shown($script:dlg, 1)
    $null = [W]::PostMessage($script:dlg, 0x10, [IntPtr]::Zero, [IntPtr]::Zero)
    $d += "; 225 %: outside work area='$out', Rename reachable=$reach"
    if (-not $out -and $reach) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh; Remove-Item $dir -Recurse -Force -ErrorAction SilentlyContinue }
}

# What a UI Automation client such as Narrator reads (#21): "2 of 18" (PositionInSet, SizeOfSet) on the sidebar's rows
# and Home's items, a Home tile's second line in its name, and the command palette's rows as a list whose highlighted
# row is selected after Down, through Get-UiaKids.
Run-Check 'accessibility-uia' {
  try {
    if (-not (Launch-Fresh $HomeStart)) { return @('FAIL', 'no main window within 5 s') }
    $null = Wait-Until { $hp = Get-HomePage; $hp -ne [IntPtr]::Zero -and [W]::IsWindowVisible($hp) } 4000
    $sb = Get-Sidebar
    $null = Wait-Until { [int][W]::SendMessage($sb, 0x8041, [IntPtr]1, [IntPtr]::Zero) -ge 0 } 5000
    Start-Sleep -Milliseconds 500
    $bad = @(); $d = @()
    # UIA ControlType ids: ListItem 50007, TabItem 50019, List 50008.
    $rows = @(Get-UiaKids $sb | Where-Object Type -eq 50007)
    $off = @(for ($i = 0; $i -lt $rows.Count; $i++) { if ($rows[$i].Pos -ne $i + 1 -or $rows[$i].Size -ne $rows.Count) { "$($rows[$i].Pos)/$($rows[$i].Size)" } })
    $objs = [Msaa]::Objects($sb)
    if ($rows.Count -lt 2 -or $off -or $objs -ne $rows.Count) { $bad += "sidebar: $($rows.Count) rows, $objs MSAA objects, out of place: $($off -join ' ')" }
    $d += "sidebar: $($rows.Count) rows read 1..$($rows.Count) of $($rows.Count), each its own MSAA object"
    $hp = Get-HomePage
    $items = @(Get-UiaKids $hp | Where-Object { $_.Type -in 50007, 50019 })
    $pills = @($items | Where-Object Type -eq 50019)
    $unset = @($items | Where-Object { $_.Pos -lt 1 -or $_.Pos -gt $_.Size })
    if ($pills.Count -ne 3 -or ($pills | Where-Object Size -ne 3) -or $unset) { $bad += "Home: $($pills.Count) pills, $($unset.Count) of $($items.Count) items without a place" }
    # A tile reads "name, second line" once: in its name, with no description that NVDA would read after it again
    # (MSAA "name | description | value"; a recent row's description holds its other columns).
    $fields = @([Msaa]::Rows($hp) | ForEach-Object { , ($_ -split ' \| ') })
    $tiles = @($fields | Where-Object { -not $_[1] -and $_[0] -like '*, *' } | ForEach-Object { $_[0] })
    $twice = @($fields | Where-Object { $_[1] -and $_[0].EndsWith(", $($_[1])") } | ForEach-Object { $_[0] })
    if (-not $tiles -or $twice) {
      $bad += "Home: $($tiles.Count) tiles name their second line, $($twice.Count) repeat it as the description"
    }
    $stock = @($tiles | Where-Object { $_ -like '*, Stored locally' })[0]
    $d += "Home: $($items.Count) items with a place, pills 1..3 of 3, $($tiles.Count) tiles name their second line once$(if ($stock) { " ('$stock')" })"
    # The palette (CMD_PALETTE 14) on Home's places; Down in its search box (control 1) moves the highlight.
    $null = Send-Command 14
    $script:pal = [IntPtr]::Zero
    $null = Wait-Until { $script:pal = [Fit]::Top([uint32]$script:cur.Id, 'FileboxPalette'); $script:pal -ne [IntPtr]::Zero } 5000
    if ($script:pal -eq [IntPtr]::Zero) { $bad += 'the palette did not open' }
    else {
      $null = Wait-Until { @([Msaa]::Rows($script:pal)).Count -ge 2 } 3000
      # A mouse move the pointer did not make, over the last row, as Windows sends one when the palette opens under a
      # resting pointer (a hosted runner's): it must not move the highlight the arrows start from.
      $r = New-Object W+RECT; $null = [W]::GetClientRect($script:pal, [ref]$r)
      $null = [W]::PostMessage($script:pal, 0x200, [IntPtr]::Zero, [IntPtr](($r.B - 20) * 65536 + [int]($r.R / 2)))
      $null = [W]::PostMessage([W]::GetDlgItem($script:pal, 1), 0x100, [IntPtr]0x28, [IntPtr]::Zero)
      # Read once the selection has moved to row 2, or at the time limit, whatever it is then.
      $script:prows = @()
      $null = Wait-Until { $script:prows = @(Get-UiaKids $script:pal | Where-Object Type -eq 50007); $script:prows.Count -ge 2 -and $script:prows[1].Sel } 8000
      $n = @([Msaa]::Rows($script:pal)).Count
      $prows = $script:prows
      $sel = @(for ($i = 0; $i -lt $prows.Count; $i++) { if ($prows[$i].Sel) { $i } })
      $two = if ($prows.Count -ge 2) { "$($prows[1].Pos)/$($prows[1].Size)" } else { '-' }
      if ($n -lt 2 -or $prows.Count -ne $n -or "$sel" -ne '1' -or $two -ne "2/$n") { $bad += "palette: $n MSAA rows, $($prows.Count) UIA list items, selected index $sel, row 2 at $two" }
      $d += "palette: $($prows.Count) rows as list items, after Down row 2 of $n is the one selected"
      $null = Send-Command 14
    }
    if ($bad) { @('FAIL', ($bad -join '; ')) } else { @('PASS', ($d -join '; ')) }
  } finally { Remove-Fresh }
}

# What a managed System.Windows.Automation client reads (#118), through Get-ManagedKids: the items of the tabs, crumbs,
# command bar, sidebar and Home, by the same names, in the same order, as MSAA's shown items.
Run-Check 'accessibility-managed' {
  try {
    if (-not (Launch-Fresh $HomeStart)) { return @('FAIL', 'no main window within 5 s') }
    $null = Wait-Until { $hp = Get-HomePage; $hp -ne [IntPtr]::Zero -and [W]::IsWindowVisible($hp) } 4000
    $sb = Get-Sidebar
    $null = Wait-Until { [int][W]::SendMessage($sb, 0x8041, [IntPtr]1, [IntPtr]::Zero) -ge 0 } 5000
    Start-Sleep -Milliseconds 500
    $bad = @(); $d = @()
    $find = { param($cls) [W]::FindWindowEx($script:main, [IntPtr]::Zero, $cls, [NullString]::Value) }
    foreach ($c in @(@('tabs', (& $find 'FileboxTabs')), @('crumbs', (& $find 'FileboxCrumbs')), @('command bar', (Get-CmdBar)), @('sidebar', $sb), @('Home', (Get-HomePage)))) {
      $msaa = @([Msaa]::Rows($c[1]) | ForEach-Object { ($_ -split ' \| ')[0] })
      $managed = Get-ManagedKids $c[1]
      if ($managed.Count -eq 0 -or ($managed -join "`n") -ne ($msaa -join "`n")) { $bad += "$($c[0]): $($managed.Count) managed items, $($msaa.Count) MSAA ('$($managed -join "', '")' vs '$($msaa -join "', '")')" }
      $d += "$($c[0]) $($managed.Count)"
    }
    if ($bad) { @('FAIL', ($bad -join '; ')) } else { @('PASS', "the managed client reads each item by its MSAA name: $($d -join ', ')") }
  } finally { Remove-Fresh }
}

# Window screenshots for the README: dark on C:\Windows (details, a row selected), light on the wallpapers with
# the preview pane, dark on Home. PrintWindow renders the window itself, so nothing else on screen is captured.
# Pixelates a rect of `bmp`: down to 1/12 and back up, nearest neighbor.
function Hide-Rect($bmp, $x, $y, $w, $h) {
  $x = [Math]::Max(0, $x); $y = [Math]::Max(0, $y); $w = [Math]::Min($w, $bmp.Width - $x); $h = [Math]::Min($h, $bmp.Height - $y)
  if ($w -le 0 -or $h -le 0) { return }
  $small = New-Object System.Drawing.Bitmap ([Math]::Max(1, [int]($w / 12))), ([Math]::Max(1, [int]($h / 12)))
  $g = [System.Drawing.Graphics]::FromImage($small); $g.InterpolationMode = 'NearestNeighbor'
  $g.DrawImage($bmp, (New-Object System.Drawing.Rectangle 0, 0, $small.Width, $small.Height), (New-Object System.Drawing.Rectangle $x, $y, $w, $h), 'Pixel'); $g.Dispose()
  $g = [System.Drawing.Graphics]::FromImage($bmp); $g.InterpolationMode = 'NearestNeighbor'; $g.PixelOffsetMode = 'Half'
  $g.DrawImage($small, (New-Object System.Drawing.Rectangle $x, $y, $w, $h), (New-Object System.Drawing.Rectangle 0, 0, $small.Width, $small.Height), 'Pixel'); $g.Dispose()
  $small.Dispose()
}
# Home's recent rows and the tile subtitles that are paths (not "Stored locally"), pixelated in `bmp`.
function Hide-HomeText($bmp) {
  $hp = Get-HomePage
  if ($hp -eq [IntPtr]::Zero -or -not [W]::IsWindowVisible($hp)) { return 0 }
  $o = Get-RelativeRect $hp $script:main
  $n = 0
  $rects = @(Get-HomeRect $hp 0xFFFF)
  for ($i = 0; $i -lt 200; $i++) { $r = Get-HomeRect $hp $i; if ($r -is [hashtable]) { $rects += $r } elseif ($r -lt 0) { break } }
  foreach ($r in $rects) { if ($r -is [hashtable]) { Hide-Rect $bmp ($o.L + $r.L) ($o.T + $r.T) ($r.R - $r.L) ($r.B - $r.T); $n++ } }
  $n
}
function Save-Shot($theme, $folder, $preview, $file, $place) {
  $script:fake = Join-Path $env:TEMP "filebox-smoke-appdata-$PID"
  Remove-Item $script:fake -Recurse -Force -ErrorAction SilentlyContinue
  New-Item -ItemType Directory -Path (Join-Path $script:fake 'filebox') -Force | Out-Null
  $ini = "[general]`r`nprofile=default`r`nlanguage=en`r`n[profile default]`r`ntheme=$theme`r`nshow_preview=$preview`r`n"
  Set-Content -Path (Join-Path $script:fake 'filebox\settings.ini') -Value $ini
  if ($place) { Set-Content -Path (Join-Path $script:fake 'filebox\window.txt') -Value $place }
  $appdata = $env:APPDATA
  try { $env:APPDATA = $script:fake; $null = Launch $folder } finally { $env:APPDATA = $appdata }
  Wait-Until { (Get-Count $script:main) -ge 1 } 3000 | Out-Null
  $null = Set-Foreground $script:main
  $list = Get-List $script:main
  foreach ($k in 0x24, 0x28, 0x28) { $null = [W]::PostMessage($list, 0x100, [IntPtr]$k, [IntPtr]::Zero) }
  Start-Sleep -Milliseconds 2000
  $bmp = Get-WindowBitmap $script:main
  $hidden = Hide-HomeText $bmp
  $bmp.Save($file, [System.Drawing.Imaging.ImageFormat]::Png)
  $size = "$($bmp.Width)x$($bmp.Height)"; $bmp.Dispose()
  @('PASS', "$file ($size; $hidden areas pixelated)")
}
Add-Type @'
using System; using System.Runtime.InteropServices;
public static class P {
  [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("kernel32.dll")] static extern IntPtr OpenProcess(uint access, bool inherit, uint pid);
  [DllImport("kernel32.dll")] static extern IntPtr VirtualAllocEx(IntPtr p, IntPtr a, UIntPtr size, uint type, uint protect);
  [DllImport("kernel32.dll")] static extern bool VirtualFreeEx(IntPtr p, IntPtr a, UIntPtr size, uint type);
  [DllImport("kernel32.dll")] static extern bool WriteProcessMemory(IntPtr p, IntPtr a, int[] buf, UIntPtr n, out UIntPtr done);
  [DllImport("kernel32.dll")] static extern bool ReadProcessMemory(IntPtr p, IntPtr a, int[] buf, UIntPtr n, out UIntPtr done);
  [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr h);
  [DllImport("user32.dll")] static extern IntPtr SendMessage(IntPtr h, uint m, IntPtr w, IntPtr l);
  [DllImport("user32.dll")] static extern uint GetMenuState(IntPtr m, uint item, uint flags);
  [DllImport("user32.dll")] static extern int GetMenuItemCount(IntPtr m);
  public static string Checks(IntPtr menu) { IntPtr m = SendMessage(menu, 0x1E1, IntPtr.Zero, IntPtr.Zero); int n = GetMenuItemCount(m); var sb = new System.Text.StringBuilder(); for (int i = 0; i < n; i++) sb.Append((GetMenuState(m, (uint)i, 0x400) & 0x8) != 0 ? 'x' : '.'); return sb.ToString(); }
  // Sends msg(w, ptr to `buf` in the target process) and returns the result; buf holds the struct before and after.
  public static long Call(IntPtr h, uint msg, long w, int[] buf, out int[] after) {
    uint pid; GetWindowThreadProcessId(h, out pid);
    IntPtr p = OpenProcess(0x0008 | 0x0010 | 0x0020, false, pid);
    IntPtr mem = VirtualAllocEx(p, IntPtr.Zero, (UIntPtr)(uint)(buf.Length * 4), 0x3000, 0x04);
    UIntPtr n; WriteProcessMemory(p, mem, buf, (UIntPtr)(uint)(buf.Length * 4), out n);
    long r = (long)SendMessage(h, msg, (IntPtr)w, mem);
    after = new int[buf.Length];
    ReadProcessMemory(p, mem, after, (UIntPtr)(uint)(buf.Length * 4), out n);
    VirtualFreeEx(p, mem, UIntPtr.Zero, 0x8000); CloseHandle(p);
    return r;
  }
}
'@
function Set-Mtime($path, $days) { (Get-Item -LiteralPath $path).LastWriteTime = (Get-Date).AddDays(-$days) }
# A folder: 4 files now, 3 files 800 days old, grouped by Date modified (shell column 3), Details.
function New-GroupDir($name) {
  $dir = Join-Path $env:TEMP "$name-$PID"
  Remove-Item $dir -Recurse -Force -ErrorAction SilentlyContinue
  New-Item -ItemType Directory -Path $dir -Force | Out-Null
  foreach ($n in 'a1.txt', 'a2.txt', 'a3.log', 'a4.txt') { Set-Content -Path (Join-Path $dir $n) -Value 'x' }
  foreach ($n in 'o1.txt', 'o2.md', 'o3.txt') { $f = Join-Path $dir $n; Set-Content -Path $f -Value 'x'; Set-Mtime $f 800 }
  $dir
}
function Launch-Grouped($dir) {
  $script:fake = Join-Path $env:TEMP "filebox-smoke-appdata-$PID"
  New-Profile $script:fake
  [IO.File]::WriteAllText((Join-Path $script:fake 'filebox\folders.txt'), "format=1`ndetails`t3`t1`t3`t`t$dir`n")
  $appdata = $env:APPDATA
  try { $env:APPDATA = $script:fake; $null = Launch $dir } finally { $env:APPDATA = $appdata }
}
function Get-Rect($list, $msg, $w, $a0) {
  $after = $null
  $r = [P]::Call($list, $msg, $w, @(0, $a0, 0, 0), [ref]$after)
  @{ ok = $r; L = $after[0]; T = $after[1]; R = $after[2]; B = $after[3] }
}

function Gstate($list) { "g0=" + [int][W]::SendMessage($list, 0x8061, [IntPtr]0, [IntPtr]::Zero) + " g1=" + [int][W]::SendMessage($list, 0x8061, [IntPtr]1, [IntPtr]::Zero) }
function Click-At($list, $v) { $at = [IntPtr]$v; $null = [W]::PostMessage($list, 0x201, [IntPtr]1, $at); $null = [W]::PostMessage($list, 0x202, [IntPtr]0, $at); Start-Sleep -Milliseconds 300 }
Run-Check 'tile-padding' {
  # This PC: an actual native cell with an app-owned checkbox. Selecting
  # and clearing the projected slot must not shift the allocated tile.
  $script:fake = Join-Path $env:TEMP "filebox-smoke-appdata-$PID"
  New-Profile $script:fake
  Add-Content (Join-Path $script:fake 'filebox\settings.ini') -Value "[profile default]`r`nitem_checkboxes=true`r`n"
  $appdata = $env:APPDATA
  try {
    $env:APPDATA = $script:fake
    if (-not (Launch 'shell:MyComputerFolder')) { return @('FAIL', 'no main window') }
    $env:APPDATA = $appdata
    if (-not (Wait-Until { (Get-Count $script:main) -gt 0 } 5000)) { return @('FAIL', 'no drive rows') }
    $list = Get-List $script:main
    $dpi = [W]::GetDpiForWindow($list)
    $px = { param($v) [int][Math]::Floor(($v * $dpi + 48) / 96) }
    [W]::SetItemState($list, -1, 0, 2)
    $r = Get-Rect $list 0x100E 0 0
    $info = $null; $ok = [P]::Call($list, 0x10A3, 0, @(40,7,0,0,0,0,0,0,0,0), [ref]$info)
    if ($r.ok -eq 0 -or $ok -eq 0) { return @('FAIL', 'no native tile geometry') }
    $x = $r.L + (& $px 2) + (& $px 8) + [int][Math]::Floor((& $px 16) / 2)
    $y = [int][Math]::Floor(($r.T + $r.B) / 2)
    $hit = ($y -shl 16) -bor $x
    $selected = { ([int][W]::SendMessage($list, 0x102C, [IntPtr]0, [IntPtr]2) -band 2) -ne 0 }
    Click-At $list $hit
    $on = & $selected
    $after = Get-Rect $list 0x100E 0 0
    Click-At $list $hit
    $off = -not (& $selected)
    $same = ($r.L -eq $after.L -and $r.R -eq $after.R -and $r.T -eq $after.T -and $r.B -eq $after.B)
    $d = "native size=$($info[3])x$($info[4]); fixed=$($info[2] -band 3); checked=$on; unchecked=$off; same bounds=$same"
    if (($info[2] -band 3) -eq 3 -and $info[4] -gt 0 -and $on -and $off -and $same) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { $env:APPDATA = $appdata; Remove-Fresh }
}
# Picks the first entry of the open popup ($script:menu) that matches $pattern, by the keys a user would press.
function Menu-Pick($pattern) {
  $e = @([W]::MenuEntries($script:menu) | ForEach-Object { $_ -replace '^\*', '' })
  $target = -1; for ($k = 0; $k -lt $e.Count; $k++) { if ($e[$k] -ne '-' -and $e[$k] -like $pattern) { $target = $k; break } }
  if ($target -lt 0) { return $false }
  # Down until the entry itself is lit: a pointer resting where the menu opened lights the one under it, and Down goes
  # on from there.
  for ($n = 0; $n -le 2 * $e.Count; $n++) {
    if (@([W]::MenuEntries($script:menu))[$target] -like '[*]*') { $null = [W]::PostMessage($script:menu, 0x100, [IntPtr]0x0D, [IntPtr]::Zero); return $true }
    $null = [W]::PostMessage($script:menu, 0x100, [IntPtr]0x28, [IntPtr]::Zero); Start-Sleep -Milliseconds 30
  }
  $false
}
Run-Check 'look-text-size' {
  # At 225 % text size (forced with FILEBOX_TEXT_SCALE): This PC in a 900x620 window opens at the top of its drive
  # tile, a group header is as tall as its text and its chevron grew with it, a tile in a narrow window is no
  # wider than the list, and the View menu's check mark keeps its raw-DPI geometry (no text-scale enlargement).
  # The chevron and the mark are measured at 100 % too.
  if (-not ('FileboxSmoke.Move' -as [type])) { Add-Type -Namespace FileboxSmoke -Name Move -MemberDefinition '[DllImport("user32.dll")] public static extern bool MoveWindow(IntPtr h, int x, int y, int w, int hh, bool repaint);' }
  if (-not ('FileboxSmoke.MenuRect' -as [type])) { Add-Type -Namespace FileboxSmoke -Name MenuRect -MemberDefinition '[DllImport("user32.dll")] public static extern bool GetMenuItemRect(IntPtr h, IntPtr m, uint i, int[] r);' }
  # Height of the first checked entry's mark, in pixels: the leftmost run of columns in its row that differ from the
  # row's own background, as PrintWindow renders the menu.
  $markHeight = {
    $hm = [W]::SendMessage($script:menu, 0x1E1, [IntPtr]::Zero, [IntPtr]::Zero)
    $i = [P]::Checks($script:menu).IndexOf('x')
    if ($i -lt 0) { return -1 }
    $a = [int[]]::new(4); $null = [FileboxSmoke.MenuRect]::GetMenuItemRect([IntPtr]::Zero, $hm, [uint32]$i, $a)
    $ir = [pscustomobject]@{ L = $a[0]; T = $a[1]; R = $a[2]; B = $a[3] }
    $wr = New-Object W+RECT; $null = [W]::GetWindowRect($script:menu, [ref]$wr)
    $bmp = Get-WindowBitmap $script:menu
    try {
      $l = $ir.L - $wr.L; $t = $ir.T - $wr.T; $bg = $bmp.GetPixel($ir.R - $wr.L - 3, $t + 2)
      $off = { param($c) [Math]::Abs($c.R - $bg.R) + [Math]::Abs($c.G - $bg.G) + [Math]::Abs($c.B - $bg.B) -gt 90 }
      $rows = @{}; $seen = $false
      for ($x = $l; $x -lt $ir.R - $wr.L; $x++) {
        $hit = @(for ($y = $t; $y -lt $ir.B - $wr.T; $y++) { if (& $off $bmp.GetPixel($x, $y)) { $y } })
        if ($hit.Count) { $seen = $true; $hit | ForEach-Object { $rows[$_] = 1 } } elseif ($seen) { break }
      }
      if ($rows.Count) { ($rows.Keys | Measure-Object -Maximum).Maximum - ($rows.Keys | Measure-Object -Minimum).Minimum + 1 } else { 0 }
    } finally { $bmp.Dispose() }
  }
  $dir = New-GroupDir 'filebox-smoke-textsize'
  $out = [ordered]@{}
  try {
    foreach ($scale in '100', '225') {
      $env:FILEBOX_TEXT_SCALE = $scale
      try {
        Launch-Grouped $dir
        $null = [FileboxSmoke.Move]::MoveWindow($script:main, 20, 10, 1400, 780, $true)
        $list = Get-List $script:main
        $null = Wait-Until { (Get-Count $script:main) -eq 7 } 5000; Start-Sleep -Milliseconds 500
        # Asked until it answers: a reload once made it answer -1 (#128); groups-reload checks that it no longer does.
        $null = Wait-Until { $script:chev = [int][W]::SendMessage($list, 0x8062, [IntPtr]0, [IntPtr]::Zero); $script:chev -ge 0 } 3000
        $g = Get-Rect $list 0x1062 0 1; $row = [W]::ItemRect($list, 0)
        $out["chevron$scale"] = ($script:chev -band 0xFFFF) - $g.L
        $out["header$scale"] = $g.B - $g.T; $out["row$scale"] = $row.B - $row.T
        $null = Send-Command 48
        if ((Wait-Menu 5000) -ne [IntPtr]::Zero) {
          # PrintWindow can return an empty frame on the hidden desktop. Require an actual mark on both menus.
          for ($attempt = 0; $attempt -lt 5; $attempt++) {
            Start-Sleep -Milliseconds 250
            $out["mark$scale"] = & $markHeight
            if ($out["mark$scale"] -gt 0) { break }
          }
          Close-Menu
        }
        if ($scale -eq '225') {
          $null = Send-Command 66
          $null = [FileboxSmoke.Move]::MoveWindow($script:main, 20, 10, 500, 780, $true); Start-Sleep -Milliseconds 800
          $cr = New-Object W+RECT; $null = [W]::GetClientRect($list, [ref]$cr)
          $t = [W]::ItemRect($list, 0); $out.tile = $t.R - $t.L; $out.client = $cr.R
          Remove-Fresh
          $null = Launch-Fresh '::{20D04FE0-3AEA-1069-A2D8-08002B30309D}'
          $null = [FileboxSmoke.Move]::MoveWindow($script:main, 40, 40, 900, 620, $true)
          $list = Get-List $script:main
          $null = Wait-Until { (Get-Count $script:main) -ge 1 } 5000; Start-Sleep -Milliseconds 800
          $lr = New-Object W+RECT; $null = [W]::GetWindowRect($list, [ref]$lr)
          $out.drive = [W]::ItemRect($list, 0).T - $lr.T
        }
      } finally { Remove-Item Env:FILEBOX_TEXT_SCALE -ErrorAction SilentlyContinue; Remove-Fresh }
    }
    $d = ($out.GetEnumerator() | ForEach-Object { "$($_.Key)=$($_.Value)" }) -join ' '
    $ok = $out.header225 * 2 -ge $out.row225 -and $out.chevron225 * 10 -ge $out.chevron100 * 18 -and $out.tile -le $out.client -and $out.drive -ge 0 -and $out.mark100 -gt 0 -and [Math]::Abs($out.mark225 - $out.mark100) -le 2
    if ($ok) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Item $dir -Recurse -Force -ErrorAction SilentlyContinue }
}

Run-Check 'owned-menu-spacing' {
  # Native popup interaction, Filebox-owned row geometry. Measure the real opened menu, not a bitmap guess.
  if (-not ('FileboxSmoke.MenuProbe' -as [type])) {
    Add-Type -Namespace FileboxSmoke -Name MenuProbe -MemberDefinition @'
[DllImport("user32.dll")] public static extern uint GetMenuState(IntPtr m, uint i, uint flags);
[DllImport("user32.dll")] public static extern bool GetMenuItemRect(IntPtr h, IntPtr m, uint i, int[] r);
[DllImport("user32.dll")] public static extern int GetMenuItemCount(IntPtr m);
[DllImport("user32.dll")] public static extern bool SystemParametersInfoW(uint action, uint param, out int value, uint flags);
'@
  }
  $reader = 0
  if ([System.Windows.Forms.SystemInformation]::HighContrast -or ([FileboxSmoke.MenuProbe]::SystemParametersInfoW(70, 0, [ref]$reader, 0) -and $reader -ne 0)) {
    return @('SKIP', 'system high contrast or screen reader requires native menu metrics')
  }
  try {
    if (-not (Launch-Fresh 'C:\Windows')) { return @('FAIL','no main window') }
    $null = Wait-Until { (Get-Count $script:main) -gt 0 } 5000
    $null = Send-Command 48
    if ((Wait-Menu 3000) -eq [IntPtr]::Zero) { return @('FAIL','no View menu') }
    $hm = [W]::SendMessage($script:menu, 0x1E1, [IntPtr]::Zero, [IntPtr]::Zero)
    $dpi = [W]::GetDpiForWindow($script:menu)
    $minRow = [int][Math]::Ceiling(32*$dpi/96)
    $minGap = [int][Math]::Ceiling(8*$dpi/96)
    $row = -1; $gap = -1; $owner = $false; $count = [FileboxSmoke.MenuProbe]::GetMenuItemCount($hm)
    for ($i = 0; $i -lt $count; $i++) {
      $state = [FileboxSmoke.MenuProbe]::GetMenuState($hm,[uint32]$i,0x400)
      $rect = [int[]]::new(4)
      if (-not [FileboxSmoke.MenuProbe]::GetMenuItemRect([IntPtr]::Zero,$hm,[uint32]$i,$rect)) { continue }
      if ($state -band 0x800) { if ($gap -lt 0) { $gap = $rect[3]-$rect[1] } }
      elseif ($row -lt 0) { $row = $rect[3]-$rect[1]; $owner = ($state -band 0x100) -ne 0 }
    }
    $names = @([W]::MenuEntries($script:menu) | ForEach-Object { $_.TrimStart('*') })
    $picked = Menu-Pick 'Details'
    if (-not $picked) { Close-Menu }
    $closed = Wait-Until { [W]::VisibleOfProcess([uint32]$script:cur.Id, '#32768') -eq [IntPtr]::Zero } 3000
    $d = "owned=$owner, action row=$row (min $minRow), separator=$gap (min $minGap), names present=$($names -contains 'Details'), command via keyboard=$picked, dismissed=$closed"
    if ($owner -and $row -ge $minRow -and $gap -ge $minGap -and ($names -contains 'Details') -and $picked -and $closed) { @('PASS',$d) } else { @('FAIL',$d) }
  } finally { Close-Menu; Remove-Fresh }
}

Run-Check 'text-size-live' {
  # A Windows text size change with a grouped folder open (FILEBOX_TEXT_SCALE read from a file, then WM_SETTINGCHANGE
  # as Windows sends it): the group header grows to 225 % and shrinks back, and at 225 % the sidebar is wide enough for
  # "Downloads" and "Documents" in its font while at 100 % it keeps its width (#24).
  if (-not ('FileboxSmoke.TextLive' -as [type])) {
    Add-Type -Namespace FileboxSmoke -Name TextLive -MemberDefinition @'
[DllImport("user32.dll")] public static extern uint GetDpiForWindow(IntPtr h);
[DllImport("user32.dll")] public static extern bool MoveWindow(IntPtr h, int x, int y, int w, int hh, bool repaint);
[DllImport("user32.dll")] static extern IntPtr GetDC(IntPtr h);
[DllImport("user32.dll")] static extern int ReleaseDC(IntPtr h, IntPtr dc);
[DllImport("gdi32.dll", CharSet=CharSet.Unicode)] static extern IntPtr CreateFontW(int h, int w, int e, int o, int wt, uint i, uint u, uint s, uint cs, uint op, uint cp, uint q, uint pf, string face);
[DllImport("gdi32.dll")] static extern IntPtr SelectObject(IntPtr dc, IntPtr o);
[DllImport("gdi32.dll")] static extern bool DeleteObject(IntPtr o);
[DllImport("gdi32.dll", CharSet=CharSet.Unicode)] static extern bool GetTextExtentPoint32W(IntPtr dc, string s, int n, out long size);
// Widest of `texts` in the app's default UI font (Segoe UI Variable Text, 10 pt) at `dpi`, in pixels.
public static int Widest(uint dpi, string[] texts) {
  IntPtr dc = GetDC(IntPtr.Zero), f = CreateFontW(-(10 * (int)dpi / 72), 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, "Segoe UI Variable Text");
  IntPtr old = SelectObject(dc, f); int w = 0;
  foreach (var t in texts) { long sz; GetTextExtentPoint32W(dc, t, t.Length, out sz); w = Math.Max(w, (int)(sz & 0xFFFFFFFF)); }
  SelectObject(dc, old); DeleteObject(f); ReleaseDC(IntPtr.Zero, dc); return w;
}
'@
  }
  $dir = New-GroupDir 'filebox-smoke-textlive'
  $file = Join-Path $env:TEMP "filebox-smoke-textscale-$PID.txt"
  $out = [ordered]@{}
  try {
    [IO.File]::WriteAllText($file, '100')
    $env:FILEBOX_TEXT_SCALE = "@$file"
    try { Launch-Grouped $dir } finally { Remove-Item Env:FILEBOX_TEXT_SCALE -ErrorAction SilentlyContinue }
    $null = [FileboxSmoke.TextLive]::MoveWindow($script:main, 20, 10, 1400, 780, $true)
    $list = Get-List $script:main; $sb = Get-Sidebar
    $null = Wait-Until { (Get-Count $script:main) -eq 7 } 5000; Start-Sleep -Milliseconds 500
    $dpi = [FileboxSmoke.TextLive]::GetDpiForWindow($script:main)
    foreach ($scale in '100', '225', '100') {
      if ($out.Count) { [IO.File]::WriteAllText($file, $scale); $null = [W]::SendMessage($script:main, 0x1A, [IntPtr]::Zero, [IntPtr]::Zero); Start-Sleep -Milliseconds 600 }
      $null = Wait-Until { [int][W]::SendMessage($list, 0x8062, [IntPtr]0, [IntPtr]::Zero) -ge 0 } 3000
      $g = Get-Rect $list 0x1062 0 1; $row = [W]::ItemRect($list, 0)
      $c = New-Object W+RECT; $null = [W]::GetClientRect($sb, [ref]$c); $w = New-Object W+RECT; $null = [W]::GetWindowRect($sb, [ref]$w)
      $k = if ($out.Contains("header$scale")) { "${scale}b" } else { $scale }
      $out["header$k"] = $g.B - $g.T; $out["row$k"] = $row.B - $row.T; $out["side$k"] = $w.R - $w.L; $out["inner$k"] = $c.R
    }
    # Current navigation spacing: effective font em is capped at 18 DIP.
    # The label box subtracts both outer/inner paddings, the icon and its gap
    # (layout/spacing.rs, sidebar.rs). Test actual text-fit and round-trip,
    # not an old fixed 220 DIP sidebar width.
    $f100 = 10.0 * 96 / 72
    $f225 = [Math]::Min(18.0, $f100 * 2.25)
    $unit = [int][Math]::Floor([Math]::Min(5.0, [Math]::Max(2.0, $f225 / 4)) + 0.5)
    $icon = [int][Math]::Floor(18.0 * $f225 / 13 + 0.5)
    $px = { param($v) [int][Math]::Floor($v * $dpi / 96) }
    $s = { param($v) [int][Math]::Floor(($v * $dpi + 48) / 96) }
    $out.room225 = $out.inner225 - 5 * (& $px (2 * $unit)) - (& $px $icon)
    $out.text225 = [FileboxSmoke.TextLive]::Widest([uint32][Math]::Floor(($dpi * 225 + 50) / 100), @('Downloads', 'Documents'))
    $out.min100 = & $s ([Math]::Ceiling(11 * $f100)); $out.max100 = & $s ([Math]::Ceiling(20 * $f100))
    $d = ($out.GetEnumerator() | ForEach-Object { "$($_.Key)=$($_.Value)" }) -join ' '
    # Filebox group band includes measured content plus 12/6 DIP insets;
    # even a 12 DIP chevron sets a lower bound. Test the real control, not
    # the requested image-list height, so a native layout refusal is visible.
    $groupMin100 = (& $s 12) + (& $s 12) + (& $s 6)
    $d += " groupMin100=$groupMin100"
    $ok = $out.header100 -ge $groupMin100 -and $out.header225 * 2 -ge $out.row225 -and $out.header225 -gt $out.header100 -and $out.header100b -eq $out.header100 -and $out.row100b -eq $out.row100 -and $out.side100 -ge $out.min100 -and $out.side100 -le $out.max100 -and $out.side225 -ge $out.side100 -and $out.side100b -eq $out.side100 -and $out.text225 -le $out.room225
    if ($ok) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh; Remove-Item $dir, $file -Recurse -Force -ErrorAction SilentlyContinue }
}

Run-Check 'groups-reload' {
  # While change reloads of a grouped folder run, the chevron hook always finds group 0: dropping the old change watch
  # answers other programs' sent messages, and it once did so while the list had no groups (#128).
  if (-not ('FileboxSmoke.Hammer' -as [type])) {
    Add-Type -Namespace FileboxSmoke -Name Hammer -MemberDefinition @'
[DllImport("user32.dll")] static extern IntPtr SendMessage(IntPtr h, uint m, IntPtr w, IntPtr l);
// Asks the hook nonstop for `ms` while a file in `dir` is rewritten every 120 ms: {asked, answered -1}.
public static long[] Run(IntPtr list, int ms, string dir) {
  var sw = System.Diagnostics.Stopwatch.StartNew(); long asked = 0, bad = 0, next = 0;
  while (sw.ElapsedMilliseconds < ms) {
    if (sw.ElapsedMilliseconds >= next) { next += 120; System.IO.File.WriteAllText(System.IO.Path.Combine(dir, "a1.txt"), "x" + next); }
    if ((long)SendMessage(list, 0x8062, IntPtr.Zero, IntPtr.Zero) == -1) bad++;
    asked++;
  }
  return new long[] { asked, bad };
}
'@
  }
  $dir = New-GroupDir 'filebox-smoke-groupsreload'
  try {
    Launch-Grouped $dir
    $list = Get-List $script:main
    $null = Wait-Until { (Get-Count $script:main) -eq 7 } 5000; Start-Sleep -Milliseconds 500
    $r = [FileboxSmoke.Hammer]::Run($list, 3000, $dir)
    $d = "asked=$($r[0]) answered-1=$($r[1])"
    if ($r[0] -gt 0 -and $r[1] -eq 0) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh; Remove-Item $dir -Recurse -Force -ErrorAction SilentlyContinue }
}

Run-Check 'slow-icon' {
  # Files whose icons take 2 s to look up (FILEBOX_SLOW_ICON_MS, a cold file's stand-in), one on the first screen and
  # one below it, hold neither the folder nor the window (#129): the rows show within 1.5 s of the start, the window
  # answers within 250 ms while scrolled to the second, and row 0's icon replaces its placeholder 2 s on.
  $dir = Join-Path $env:TEMP "filebox-smoke-slowicon-$PID"
  New-Item -ItemType Directory $dir -Force | Out-Null
  $image = { param($row) $after = $null; $null = [P]::Call($list, 0x104B, 0, @(2, $row) + @(0) * 20, [ref]$after); $after[9] }
  try {
    # .ico files: their own picture is their icon, so the real one differs from the placeholder by type.
    $bmp = New-Object System.Drawing.Bitmap 16, 16; $bmp.SetPixel(0, 0, [System.Drawing.Color]::Red)
    foreach ($n in 'a-slow-icon.ico', 'm-slow-icon.ico') { $fs = [IO.File]::Create((Join-Path $dir $n)); [System.Drawing.Icon]::FromHandle($bmp.GetHicon()).Save($fs); $fs.Close() }
    foreach ($k in 1..60) { Set-Content (Join-Path $dir ('b{0:D2}.txt' -f $k)) 'x' }
    $env:FILEBOX_SLOW_ICON_MS = '2000'
    $sw = [Diagnostics.Stopwatch]::StartNew()
    if (-not (Launch-Fresh $dir)) { return @('FAIL', 'no main window within 5 s') }
    $null = Wait-Until { (Get-Count $script:main) -eq 62 } 5000
    $shown = $sw.ElapsedMilliseconds
    $list = Get-List $script:main
    $first = & $image 0
    $null = [W]::PostMessage($list, 0x1013, [IntPtr]61, [IntPtr]::Zero)  # LVM_ENSUREVISIBLE, posted: a stall must not hold the script
    $worst = 0; $rt = [Diagnostics.Stopwatch]::StartNew()
    while ($rt.ElapsedMilliseconds -lt 1000) {
      $t = [Diagnostics.Stopwatch]::StartNew(); $res = [IntPtr]::Zero
      $null = [W]::SendMessageTimeout($script:main, 0, [IntPtr]::Zero, [IntPtr]::Zero, 0, 5000, [ref]$res)
      $worst = [Math]::Max($worst, $t.ElapsedMilliseconds); Start-Sleep -Milliseconds 20
    }
    $null = Wait-Until { (& $image 0) -ne $first } 5000
    $later = & $image 0; $arrived = $sw.ElapsedMilliseconds
    $d = "shown=${shown}ms worst-roundtrip=${worst}ms row0=$first->$later at ${arrived}ms"
    if ($shown -lt 1500 -and $worst -lt 250 -and $later -ne $first -and $arrived -ge 2000) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Item Env:FILEBOX_SLOW_ICON_MS -ErrorAction SilentlyContinue; Remove-Fresh; Remove-Item $dir -Recurse -Force -ErrorAction SilentlyContinue }
}

Run-Check 'view-menu-details' {
  # While Details shows a folder the View menu offers Choose details..., which opens the dialog; Icons do not offer it.
  try {
    if (-not (Launch-Fresh 'C:\Windows')) { return @('FAIL', 'no main window within 5 s') }
    Wait-Until { (Get-Count $script:main) -ge 1 } 3000 | Out-Null
    $bar = Get-CmdBar
    $entries = { Click-Button $bar 48; $null = Wait-Menu 2000; @([W]::MenuEntries($script:menu) | ForEach-Object { $_.TrimStart('*') }) }
    $null = Send-Command 25
    $offered = (& $entries) -contains 'Choose details...'
    $picked = Menu-Pick 'Choose details...'
    $shown = Wait-Until { $script:dlg = [W]::VisibleOfProcess([uint32]$script:cur.Id, 'FileboxDetails'); $script:dlg -ne [IntPtr]::Zero } 3000
    if ($shown) { $null = [W]::PostMessage($script:dlg, 0x10, [IntPtr]::Zero, [IntPtr]::Zero) }
    $gone = Wait-Until { [W]::VisibleOfProcess([uint32]$script:cur.Id, 'FileboxDetails') -eq [IntPtr]::Zero } 3000
    $null = Send-Command 26; Start-Sleep -Milliseconds 300
    $icons = (& $entries) -contains 'Choose details...'
    Close-Menu
    $d = "Details: Choose details... offered=$offered, picked=$picked, its dialog showed=$shown and closed=$gone; Large icons offer it=$icons"
    if ($offered -and $picked -and $shown -and $gone -and -not $icons) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh }
}

function New-TypesDir($name) {
  $dir = Join-Path (Join-Path $env:TEMP "$name-$PID") 'types'
  Remove-Item (Split-Path $dir) -Recurse -Force -ErrorAction SilentlyContinue
  New-Item -ItemType Directory -Path $dir -Force | Out-Null
  foreach ($n in 'a1.txt', 'a2.txt', 'a3.txt', 'b1.md', 'b2.md', 'c1.log') { Set-Content -Path (Join-Path $dir $n) -Value 'x' }
  $dir
}
function Hdr-Rect($hdr, $i) { $a = $null; $r = [P]::Call($hdr, 0x1207, $i, @(0, 0, 0, 0), [ref]$a); @{ L = $a[0]; T = $a[1]; R = $a[2]; B = $a[3] } }
function Right-Click-Header($list, $hdr, $i) {
  $r = Hdr-Rect $hdr $i
  $w = New-Object W+RECT; $null = [W]::GetWindowRect($hdr, [ref]$w)
  $x = $w.L + [int](($r.L + $r.R) / 2); $y = $w.T + [int](($r.T + $r.B) / 2)
  $null = [W]::PostMessage($list, 0x7B, $hdr, [IntPtr](($y -shl 16) -bor $x))
}
function Col-Width($list, $i) { [int][W]::SendMessage($list, 0x101D, [IntPtr]$i, [IntPtr]::Zero) }

Run-Check 'columns-fold' {
  # Groups by Date modified, four rows today and three long ago. A click on a group's chevron folds it on the virtual list:
  # the list and the listing agree, the rows have no rectangle, Select all leaves them out, type-ahead stays out of them.
  $dir = New-GroupDir 'filebox-smoke-fold'
  try {
    Launch-Grouped $dir
    if (-not (Wait-Until { (Get-Count $script:main) -eq 7 } 5000)) { return @('FAIL', "count=$(Get-Count $script:main)") }
    Start-Sleep -Milliseconds 800
    $list = Get-List $script:main
    $start = Gstate $list
    # Clicked again when the list was still busy with its first paint and took no click.
    $folded = Wait-Until { Click-At $list ([int][W]::SendMessage($list, 0x8062, [IntPtr]0, [IntPtr]::Zero)); (Gstate $list) -like 'g0=3*' } 5000
    $hidden = @(0..3 | Where-Object { (Get-Rect $list 0x100E $_ 0).ok -eq 0 }).Count
    $null = Send-Command 4; Start-Sleep -Milliseconds 1200
    $f5 = (Gstate $list) -like 'g0=3*'
    [W]::SetItemState($list, -1, 0, 3); [W]::SetItemState($list, 4, 3, 3)
    $null = [W]::PostMessage($list, 0x102, [IntPtr][int][char]'a', [IntPtr]1); Start-Sleep -Milliseconds 300
    $stays = [int][W]::SendMessage($list, 0x100C, [IntPtr]-1, [IntPtr]1) -eq 4
    $null = Send-Command 75; Start-Sleep -Milliseconds 300
    $all = (Get-Status) -like '7 items, 3 selected*'
    Click-At $list ([int][W]::SendMessage($list, 0x8062, [IntPtr]0, [IntPtr]::Zero))
    $open = (Gstate $list) -like 'g0=0*'
    $d = "start $start; folded by the chevron click=$folded, rows without a rectangle=$hidden of 4, kept by F5=$f5, type-ahead stayed out=$stays, Select all '$(Get-Status)'=$all, unfolded by a second click=$open"
    if ($start -eq 'g0=0 g1=0' -and $folded -and $hidden -eq 4 -and $f5 -and $stays -and $all -and $open) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh; Remove-Item $dir -Recurse -Force -ErrorAction SilentlyContinue }
}

function Dbl-At($list, $v) {
  $at = [IntPtr]$v
  foreach ($m in @(0x201, 0x202, 0x203, 0x202)) { $null = [W]::PostMessage($list, $m, [IntPtr]$(if ($m -eq 0x202) { 0 } else { 1 }), $at) }
  Start-Sleep -Milliseconds 400
}

Run-Check 'show-in-folder-folded' {
  # A file in a folded group: its group opens, and the file is selected.
  $dir = New-GroupDir 'filebox-smoke-showfold'
  try {
    $env:FILEBOX_FOLDER_HANDLER = '1'
    try { Launch-Grouped $dir } finally { Remove-Item Env:FILEBOX_FOLDER_HANDLER -ErrorAction SilentlyContinue }
    $list = Get-List $script:main
    if (-not (Wait-Until { (Get-Count $script:main) -eq 7 -and [W]::ShownAt($dir) -eq $script:main } 5000)) { return @('FAIL', "count=$(Get-Count $script:main) listed=$([W]::ShownAt($dir) -eq $script:main)") }
    $folded = Wait-Until { Click-At $list ([int][W]::SendMessage($list, 0x8062, [IntPtr]0, [IntPtr]::Zero)); (Gstate $list) -like 'g0=3*' } 5000
    if (-not $folded -or [W]::ShownAt($dir) -ne $script:main) { return @('FAIL', "folded=$folded") }
    $hr = [W]::ShowItems($dir, [string[]]@('a2.txt'))
    $picked = { $rows = Get-RowNames $list; ((Get-SelectedRows $list) | ForEach-Object { [IO.Path]::GetFileNameWithoutExtension($rows[$_]) }) -join ',' }
    $ok = Wait-Until { (& $picked) -eq 'a2' } 3000
    $d = "folded=$folded; asked a2 hr=$hr, selected $(& $picked), groups $(Gstate $list)"
    if ($ok -and $hr -eq 0 -and (Gstate $list) -like 'g0=0*') { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh; Remove-Item $dir -Recurse -Force -ErrorAction SilentlyContinue }
}

Run-Check 'columns-fold-select' {
  # No row of a folded group stays selected, whatever selects it: the list's own select-all, one row set as a drag or
  # Shift+click sets it, Invert, Select all. A double click on a group header's text folds the group through the listing
  # (the list and the listing agree) and unfolds it again; one on the chevron ends where two clicks would: open again.
  $dir = New-GroupDir 'filebox-smoke-foldsel'
  try {
    Launch-Grouped $dir
    if (-not (Wait-Until { (Get-Count $script:main) -eq 7 } 5000)) { return @('FAIL', "count=$(Get-Count $script:main)") }
    Start-Sleep -Milliseconds 800
    $list = Get-List $script:main
    $null = [W]::SendMessage($list, 0x8060, [IntPtr]0, [IntPtr]::Zero)
    [W]::SetItemState($list, -1, 2, 2); Start-Sleep -Milliseconds 200
    $all = (Get-SelectedRows $list) -join ','
    [W]::SetItemState($list, 1, 2, 2); Start-Sleep -Milliseconds 200
    $one = (Get-SelectedRows $list) -join ','
    $null = Send-Command 56; Start-Sleep -Milliseconds 300
    $inv = (Get-SelectedRows $list) -join ','
    $null = Send-Command 75; Start-Sleep -Milliseconds 300
    $status = Get-Status
    $null = [W]::SendMessage($list, 0x8060, [IntPtr]0, [IntPtr]::Zero)
    [W]::SetItemState($list, -1, 0, 3)
    $chev = [int][W]::SendMessage($list, 0x8062, [IntPtr]0, [IntPtr]::Zero)
    Dbl-At $list ($chev + 160)
    $byText = Gstate $list
    Dbl-At $list ($chev + 160)
    $textAgain = Gstate $list
    Dbl-At $list $chev
    $byChevron = Gstate $list
    $d = "group 0 folded: list select-all kept '$all', row 1 set '$one', Invert '$inv', Select all '$status'; double click on the header text: $byText, again: $textAgain; on the chevron: $byChevron"
    if ($all -eq '4,5,6' -and $one -eq '4,5,6' -and $inv -eq '' -and $status -like '7 items, 3 selected*' -and $byText -eq 'g0=3 g1=0' -and $textAgain -eq 'g0=0 g1=0' -and $byChevron -eq 'g0=0 g1=0') { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh; Remove-Item $dir -Recurse -Force -ErrorAction SilentlyContinue }
}

Run-Check 'columns-fold-menu' {
  # The Sort menu folds every group ("Collapse all groups" leaves no selected row and no row with a rectangle, "Expand all
  # groups" brings the rows back); a right click on a group's header band opens a menu that folds that group alone.
  $dir = New-GroupDir 'filebox-smoke-foldmenu'
  try {
    Launch-Grouped $dir
    if (-not (Wait-Until { (Get-Count $script:main) -eq 7 } 5000)) { return @('FAIL', "count=$(Get-Count $script:main)") }
    Start-Sleep -Milliseconds 800
    $list = Get-List $script:main
    [W]::SetItemState($list, -1, 0, 3); [W]::SetItemState($list, 1, 3, 3)
    Click-Button (Get-CmdBar) 47; $null = Wait-Menu 2000
    $entries = @([W]::MenuEntries($script:menu))
    $offered = ($entries -contains 'Collapse all groups') -and ($entries -contains 'Expand all groups')
    $null = Menu-Pick 'Collapse all groups'; Start-Sleep -Milliseconds 600
    $folded = Gstate $list
    $hidden = @(0..6 | Where-Object { (Get-Rect $list 0x100E $_ 0).ok -eq 0 }).Count
    $selected = (Get-SelectedRows $list).Count
    Click-Button (Get-CmdBar) 47; $null = Wait-Menu 2000
    $null = Menu-Pick 'Expand all groups'; Start-Sleep -Milliseconds 600
    $open = Gstate $list
    $shown = @(0..6 | Where-Object { (Get-Rect $list 0x100E $_ 0).ok -ne 0 }).Count
    $at = [int][W]::SendMessage($list, 0x8062, [IntPtr]0, [IntPtr]::Zero)
    $null = [W]::PostMessage($list, 0x204, [IntPtr]2, [IntPtr]$at); $null = [W]::PostMessage($list, 0x205, [IntPtr]0, [IntPtr]$at)
    $menu = (Wait-Menu 3000) -ne [IntPtr]::Zero
    $first = if ($menu) { (@([W]::MenuEntries($script:menu)) | Select-Object -First 1) } else { '' }
    if ($menu) { $null = Menu-Pick 'Collapse group'; Start-Sleep -Milliseconds 600 }
    $one = Gstate $list
    $d = "Sort menu offers both=$offered; Collapse all: $folded, rows without a rectangle=$hidden of 7, selected rows=$selected; Expand all: $open, rows with a rectangle=$shown of 7; right click on the header: menu=$menu first entry '$first', after Collapse group: $one"
    if ($offered -and $folded -eq 'g0=3 g1=3' -and $hidden -eq 7 -and $selected -eq 0 -and $open -eq 'g0=0 g1=0' -and $shown -eq 7 -and $menu -and $first -eq 'Collapse group' -and $one -eq 'g0=3 g1=0') { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh; Remove-Item $dir -Recurse -Force -ErrorAction SilentlyContinue }
}

Run-Check 'search-open-location' {
  # The expanded menu offers "Open file location" once in the Filebox block before the Shell Open; it opens the folder in this tab with the file
  # selected, and Back returns to the results. The search the user ran with Enter is kept in searches.txt.
  $root = Join-Path $env:TEMP "filebox-smoke-location-$PID"
  Remove-Item $root -Recurse -Force -ErrorAction SilentlyContinue
  New-Item -ItemType Directory -Path (Join-Path $root 'inner') -Force | Out-Null
  [IO.File]::WriteAllText((Join-Path $root 'inner\zqneedle1.txt'), 'x'); [IO.File]::WriteAllText((Join-Path $root 'inner\other.txt'), 'x')
  try {
    if (-not (Launch-Fresh $root)) { return @('FAIL', 'no main window within 5 s') }
    $box = [W]::VisibleEdit($script:main); $list = Get-List $script:main
    if (-not (Wait-Until { (Get-Count $script:main) -eq 1 -and (Get-Title $script:main) -like 'filebox-smoke-location*' } 5000)) { return @('FAIL', "no folder: '$(Get-Title $script:main)'") }
    $null = [W]::SendText($box, 0x0C, [IntPtr]::Zero, 'zqneedle1')
    $null = [W]::PostMessage($box, 0x100, [IntPtr]0x0D, [IntPtr]::Zero)
    if (-not (Wait-Until { (Get-Title $script:main).StartsWith('Search') -and (Get-Count $script:main) -eq 1 } 8000)) { return @('FAIL', "no result: '$(Get-Title $script:main)' count=$(Get-Count $script:main)") }
    [W]::SetItemState($list, -1, 0, 3); [W]::SetItemState($list, 0, 3, 3)
    $null = [W]::PostMessage($list, 0x7B, [IntPtr]0, [IntPtr](-1))
    if ((Wait-Menu 8000) -eq [IntPtr]::Zero) { return @('FAIL', 'no context menu') }
    $e = @([W]::MenuEntries($script:menu) | ForEach-Object { $_.TrimStart('*') })
    # The shell's Open in the shell's language (the menu's own words follow the profile's).
    $verb = @((New-Object -ComObject Shell.Application).NameSpace((Join-Path $root 'inner')).ParseName('zqneedle1.txt').Verbs() | ForEach-Object { $_.Name.Replace('&', '') } | Where-Object { $_ })[0]
    $open = [Array]::IndexOf($e, $verb)
    $location = [Array]::IndexOf($e, 'Open file location')
    $offered = $location -ge 0 -and $open -gt $location -and @($e | Where-Object { $_ -eq 'Open file location' }).Count -eq 1
    $picked = Menu-Pick 'Open file location'
    $there = Wait-Until { (Get-Title $script:main) -eq 'inner' -and (Get-Count $script:main) -eq 2 } 5000
    Start-Sleep -Milliseconds 500
    $rows = Get-SelectedRows $list; $name = if ($rows.Count -eq 1) { [W]::ItemText($list, $rows[0]) } else { '' }
    $null = Send-Command 1
    $back = Wait-Until { (Get-Title $script:main).StartsWith('Search') -and (Get-Count $script:main) -eq 1 } 5000
    $kept = Join-Path $script:fake 'filebox\searches.txt'
    $file = if (Test-Path $kept) { (Get-Content $kept -Raw).Trim() } else { '<none>' }
    $d = "menu [$($e -join ' | ')]: Open file location in own block=$offered, picked=$picked; went to 'inner' with 2 rows=$there, selected '$name'; Back to the results=$back; searches.txt '$file'"
    if ($offered -and $picked -and $there -and $name -eq 'zqneedle1.txt' -and $back -and $file -eq 'zqneedle1') { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh; Remove-Item $root -Recurse -Force -ErrorAction SilentlyContinue }
}

Run-Check 'search-kept-by-user' {
  # A search that ran because typing paused is kept only when the user picks a result (a key in the list), not when a
  # row is selected without the user's input.
  $root = Join-Path $env:TEMP "filebox-smoke-kept-$PID"
  New-Item -ItemType Directory -Path $root -Force | Out-Null
  [IO.File]::WriteAllText((Join-Path $root 'zqkept1.txt'), 'x'); [IO.File]::WriteAllText((Join-Path $root 'other.txt'), 'x')
  try {
    if (-not (Launch-Fresh $root)) { return @('FAIL', 'no main window within 5 s') }
    $box = [W]::VisibleEdit($script:main); $list = Get-List $script:main
    if (-not (Wait-Until { (Get-Count $script:main) -eq 2 } 5000)) { return @('FAIL', "no folder: '$(Get-Title $script:main)'") }
    $null = [W]::SendText($box, 0x0C, [IntPtr]::Zero, 'zqkept1')
    if (-not (Wait-Until { (Get-Title $script:main).StartsWith('Search') -and (Get-Count $script:main) -eq 1 } 8000)) { return @('FAIL', "no result: '$(Get-Title $script:main)'") }
    $kept = Join-Path $script:fake 'filebox\searches.txt'
    $read = { if (Test-Path $kept) { (Get-Content $kept -Raw).Trim() } else { '<none>' } }
    [W]::SetItemState($list, -1, 0, 3); [W]::SetItemState($list, 0, 3, 3)
    Start-Sleep -Milliseconds 300
    $byProgram = & $read
    [W]::SetItemState($list, -1, 0, 3)
    $null = [W]::PostMessage($list, 0x100, [IntPtr]0x24, [IntPtr]::Zero) # Home selects the first result
    $null = Wait-Until { (& $read) -eq 'zqkept1' } 3000
    $byKey = & $read
    $d = "searches.txt after a selection without input '$byProgram', after Home in the list '$byKey'"
    if ($byProgram -eq '<none>' -and $byKey -eq 'zqkept1') { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh; Remove-Item $root -Recurse -Force -ErrorAction SilentlyContinue }
}

# The suggestion drop-down under the address bar and the search box: filebox's own (FileboxSuggest); 1.2.1 and older
# used the system's ("Auto-Suggest Dropdown", its rows in a SysListView32), which the checks below also read, so they
# say what an older exe does. FILEBOX_SMOKE_SHOTS, when set, names a folder for their PrintWindow captures.
Add-Type -ReferencedAssemblies Accessibility @'
using System; using System.Runtime.InteropServices; using System.Collections.Generic; using Accessibility;
public static class SuggestAcc {
  [DllImport("oleacc.dll")] static extern int AccessibleObjectFromWindow(IntPtr h, uint id, ref Guid iid, [MarshalAs(UnmanagedType.Interface)] out object o);
  [DllImport("oleacc.dll")] static extern int AccessibleChildren(IAccessible p, int start, int n, [Out] object[] kids, out int got);
  [StructLayout(LayoutKind.Sequential)] struct GUITHREADINFO { public int cb, flags; public IntPtr active, focus, capture, menuOwner, moveSize, caret; public int l, t, r, b; }
  [DllImport("user32.dll")] static extern bool GetGUIThreadInfo(uint tid, ref GUITHREADINFO i);
  [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, IntPtr pid);
  [DllImport("user32.dll")] public static extern uint GetDpiForWindow(IntPtr h);
  [DllImport("user32.dll")] static extern IntPtr GetDC(IntPtr h);
  [DllImport("user32.dll")] static extern int ReleaseDC(IntPtr h, IntPtr dc);
  [DllImport("gdi32.dll", CharSet=CharSet.Unicode)] static extern IntPtr CreateFontW(int h, int w, int e, int o, int wt, uint i, uint u, uint s, uint cs, uint op, uint cp, uint q, uint pf, string face);
  [DllImport("gdi32.dll")] static extern IntPtr SelectObject(IntPtr dc, IntPtr o);
  [DllImport("gdi32.dll")] static extern bool DeleteObject(IntPtr o);
  [DllImport("gdi32.dll")] static extern bool GetTextMetricsW(IntPtr dc, int[] tm);
  [DllImport("user32.dll", CharSet=CharSet.Unicode, EntryPoint="SendMessageW")] static extern IntPtr GetText(IntPtr h, uint m, IntPtr n, System.Text.StringBuilder s);
  // An Edit's text by WM_GETTEXT: GetWindowText reads nothing from another process's controls.
  public static string Text(IntPtr h) { var s = new System.Text.StringBuilder(1024); GetText(h, 0x0D, (IntPtr)1024, s); return s.ToString(); }
  [DllImport("user32.dll")] public static extern int GetWindowLong(IntPtr h, int i);
  // The keyboard focus of the thread that owns `h`.
  public static IntPtr Focus(IntPtr h) { var i = new GUITHREADINFO(); i.cb = Marshal.SizeOf(i); GetGUIThreadInfo(GetWindowThreadProcessId(h, IntPtr.Zero), ref i); return i.focus; }
  // The line height (tmHeight) of the app's default UI font (Segoe UI Variable Text, 10 pt) at `dpi`.
  public static int TextHeight(uint dpi) {
    IntPtr dc = GetDC(IntPtr.Zero), f = CreateFontW(-(10 * (int)dpi / 72), 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, "Segoe UI Variable Text");
    IntPtr old = SelectObject(dc, f); var tm = new int[16]; GetTextMetricsW(dc, tm);
    SelectObject(dc, old); DeleteObject(f); ReleaseDC(IntPtr.Zero, dc); return tm[0];
  }
  // The window's own MSAA object: "name|role".
  public static string Self(IntPtr h) {
    Guid g = new Guid("618736E0-3C3D-11CF-810C-00AA00389B71"); object o;
    if (AccessibleObjectFromWindow(h, 0xFFFFFFFC, ref g, out o) != 0 || o == null) return "";
    var a = (IAccessible)o; string n = ""; int r = 0;
    try { n = a.get_accName(0) ?? ""; } catch {} try { r = Convert.ToInt32(a.get_accRole(0)); } catch {}
    return n + "|" + r;
  }
  // Each visible child of the window's own object with a name: "name|top|height|role".
  public static List<string> Rows(IntPtr h) {
    var rows = new List<string>();
    Guid g = new Guid("618736E0-3C3D-11CF-810C-00AA00389B71"); object o;
    if (AccessibleObjectFromWindow(h, 0xFFFFFFFC, ref g, out o) != 0 || o == null) return rows;
    var a = (IAccessible)o; int n = 0; try { n = a.accChildCount; } catch {}
    var kids = new object[Math.Min(n, 500)]; int got; AccessibleChildren(a, 0, kids.Length, kids, out got);
    for (int i = 0; i < got; i++) {
      var ka = kids[i] as IAccessible; object id = ka != null ? (object)0 : kids[i]; var owner = ka ?? a;
      string name = ""; try { name = owner.get_accName(id) ?? ""; } catch {}
      int st = 0, role = 0; try { st = Convert.ToInt32(owner.get_accState(id)); role = Convert.ToInt32(owner.get_accRole(id)); } catch {}
      if (name == "" || (st & 0x8000) != 0) continue;
      int l = 0, t = 0, w = 0, hh = 0; try { owner.accLocation(out l, out t, out w, out hh, id); } catch {}
      rows.Add(name + "|" + t + "|" + hh + "|" + role);
    }
    return rows;
  }
}
'@
function Get-SuggestPopup { foreach ($c in 'FileboxSuggest', 'Auto-Suggest Dropdown') { $h = [W]::VisibleOfProcess([uint32]$script:cur.Id, $c); if ($h -ne [IntPtr]::Zero) { return $h } }; [IntPtr]::Zero }
function Get-SuggestRows($pop) {
  $h = [W]::FindWindowEx($pop, [IntPtr]::Zero, 'SysListView32', [NullString]::Value); if ($h -eq [IntPtr]::Zero) { $h = $pop }
  @([SuggestAcc]::Rows($h) | ForEach-Object { $f = $_ -split '\|'; [pscustomobject]@{ Name = $f[0]; Top = [int]$f[1]; Height = [int]$f[2]; Role = [int]$f[3] } })
}
# A scratch profile in `theme` and `lang` with `searches` (newest first) as its past searches, showing `root`.
function Launch-Suggest($root, $theme, $searches, $lang = 'en') {
  $script:fake = Join-Path $env:TEMP "filebox-smoke-appdata-$PID"
  New-Profile $script:fake
  Set-Content -Path (Join-Path $script:fake 'filebox\settings.ini') -Value "[general]`r`nprofile=default`r`nlanguage=$lang`r`n[profile default]`r`ntheme=$theme`r`n"
  if ($searches) { [IO.File]::WriteAllText((Join-Path $script:fake 'filebox\searches.txt'), ($searches -join "`n")) }
  $appdata = $env:APPDATA
  try { $env:APPDATA = $script:fake; $ok = Launch $root } finally { $env:APPDATA = $appdata }
  $ok = $ok -and (Wait-Until { (Get-Count $script:main) -ge 1 } 5000)
  # 1.2.1 and older attach the system's drop-downs only after the first paint.
  Start-Sleep -Milliseconds 1000
  $ok
}
# Whether the keyboard focus of the main window's thread is in an Edit (the address bar or the search box).
function Test-FocusEdit { $f = [SuggestAcc]::Focus($script:main); $sb = New-Object System.Text.StringBuilder 32; $null = [W]::GetClassName($f, $sb, 32); $sb.ToString() -eq 'Edit' }
# Focuses the address bar (CMD_ADDRESS), types `typed` and one more character as keys, and waits for the drop-down.
function Type-Address($typed, $char) {
  $null = Send-Command 5
  $null = Wait-Until { Test-FocusEdit } 2000
  $script:addr = [SuggestAcc]::Focus($script:main)
  $null = [W]::SendText($script:addr, 0x0C, [IntPtr]::Zero, $typed)
  $null = [W]::SendMessage($script:addr, 0xB1, [IntPtr]$typed.Length, [IntPtr]$typed.Length)
  $null = [W]::PostMessage($script:addr, 0x102, [IntPtr][int][char]$char, [IntPtr]::Zero)
  $null = Wait-Until { (Get-SuggestPopup) -ne [IntPtr]::Zero } 5000
  Start-Sleep -Milliseconds 400
  Get-SuggestPopup
}
# The middle luminance (0-255) of window `h`'s PrintWindow capture, saved as `shot` under FILEBOX_SMOKE_SHOTS.
function Get-MedianLuma($h, $shot) {
  $bmp = Get-WindowBitmap $h
  try {
    if ($env:FILEBOX_SMOKE_SHOTS) { $bmp.Save((Join-Path $env:FILEBOX_SMOKE_SHOTS $shot), [System.Drawing.Imaging.ImageFormat]::Png) }
    $l = New-Object System.Collections.Generic.List[int]
    for ($y = 0; $y -lt $bmp.Height; $y += 2) { for ($x = 0; $x -lt $bmp.Width; $x += 2) { $c = $bmp.GetPixel($x, $y); $l.Add([int](0.299 * $c.R + 0.587 * $c.G + 0.114 * $c.B)) } }
    $l.Sort(); $l[[int]($l.Count / 2)]
  } finally { $bmp.Dispose() }
}
function New-SuggestDir($name) {
  $root = Join-Path $env:TEMP "filebox-smoke-$name-$PID"
  foreach ($d in 'inner', 'index', 'other') { New-Item -ItemType Directory -Path (Join-Path $root $d) -Force | Out-Null }
  $root
}

Run-Check 'suggest-dark' {
  # In the dark theme the address bar's drop-down is dark (the middle luminance of its capture), and it offers the
  # same folders the system's list did: the two in the typed folder that start with what was typed.
  $root = New-SuggestDir 'suggest-dark'
  try {
    if (-not (Launch-Suggest $root 'dark' $null)) { return @('FAIL', 'no main window') }
    $pop = Type-Address "$root\i" 'n'
    if ($pop -eq [IntPtr]::Zero) { return @('FAIL', 'no drop-down after typing in the address bar') }
    $luma = Get-MedianLuma $pop 'suggest-dark.png'
    $rows = @(Get-SuggestRows $pop | ForEach-Object { Split-Path $_.Name -Leaf })
    $d = "middle luminance $luma (dark below 80); rows [$($rows -join ', ')]"
    if ($luma -lt 80 -and ($rows -join ',') -eq 'index,inner') { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh; Remove-Item $root -Recurse -Force -ErrorAction SilentlyContinue }
}

Run-Check 'suggest-large-text' {
  # At 225 % text each row of the drop-down is at least a line of the UI font high, and rows do not overlap.
  $root = New-SuggestDir 'suggest-large'
  $env:FILEBOX_TEXT_SCALE = '225'
  try {
    if (-not (Launch-Suggest $root 'dark' $null)) { return @('FAIL', 'no main window') }
    $pop = Type-Address "$root\i" 'n'
    if ($pop -eq [IntPtr]::Zero) { return @('FAIL', 'no drop-down after typing in the address bar') }
    $null = Get-MedianLuma $pop 'suggest-225.png'
    $rows = @(Get-SuggestRows $pop)
    $need = [SuggestAcc]::TextHeight([uint32][Math]::Floor(([SuggestAcc]::GetDpiForWindow($script:main) * 225 + 50) / 100))
    $low = [int]::MaxValue; foreach ($r in $rows) { $low = [Math]::Min($low, $r.Height) }
    $apart = $rows.Count -ge 2 -and $rows[1].Top -ge $rows[0].Top + $rows[0].Height
    $d = "rows $($rows.Count), lowest row $low px, a line of text $need px, second row below the first=$apart"
    if ($rows.Count -ge 2 -and $low -ge $need -and $apart) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Item Env:FILEBOX_TEXT_SCALE -ErrorAction SilentlyContinue; Remove-Fresh; Remove-Item $root -Recurse -Force -ErrorAction SilentlyContinue }
}

Run-Check 'suggest-rtl' {
  # In Arabic the drop-down is filebox's own (class FileboxSuggest), mirrored (WS_EX_LAYOUTRTL) and lined up with the
  # address bar's right edge.
  $root = New-SuggestDir 'suggest-rtl'
  try {
    if (-not (Launch-Suggest $root 'light' $null 'ar')) { return @('FAIL', 'no main window') }
    $pop = Type-Address "$root\i" 'n'
    if ($pop -eq [IntPtr]::Zero) { return @('FAIL', 'no drop-down after typing in the address bar') }
    $null = Get-MedianLuma $pop 'suggest-rtl.png'
    $mirrored = ([SuggestAcc]::GetWindowLong($pop, -20) -band 0x400000) -ne 0
    $sb = New-Object System.Text.StringBuilder 64; $null = [W]::GetClassName($pop, $sb, 64); $class = $sb.ToString()
    $p = New-Object W+RECT; $null = [W]::GetWindowRect($pop, [ref]$p); $b = New-Object W+RECT; $null = [W]::GetWindowRect($script:addr, [ref]$b)
    $d = "class $class; mirrored=$mirrored; list right edge $($p.R), address bar right edge $($b.R)"
    if ($class -eq 'FileboxSuggest' -and $mirrored -and [Math]::Abs($p.R - $b.R) -le 1) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh; Remove-Item $root -Recurse -Force -ErrorAction SilentlyContinue }
}

Run-Check 'suggest-scroll' {
  # 15 suggestions with 10 in view: the accessible list holds all 15 (those out of view off screen), the wheel over the
  # address bar scrolls the list by 3, Page Down then Tab puts the tenth in the bar, and a click on the second row of a
  # fresh list goes to that folder.
  $root = Join-Path $env:TEMP "filebox-smoke-suggest-scroll-$PID"
  foreach ($i in 1..15) { New-Item -ItemType Directory -Path (Join-Path $root ('f{0:D2}' -f $i)) -Force | Out-Null }
  $out = [ordered]@{}
  try {
    if (-not (Launch-Suggest $root 'light' $null)) { return @('FAIL', 'no main window') }
    $pop = Type-Address "$root\" 'f'
    if ($pop -eq [IntPtr]::Zero) { return @('FAIL', 'no drop-down after typing in the address bar') }
    $shown = { @(Get-SuggestRows $pop | Where-Object { $_.Height -gt 0 } | ForEach-Object { ($_.Name -split '\\')[-1] }) }
    # Through Get-UiaKids (a child process): views-tip's managed client has replaced Windows' proxies in this one (#118).
    $null = Wait-Until { $script:pos = @(Get-UiaKids $pop | ForEach-Object { "$($_.Pos)/$($_.Size)" }); $script:pos.Count -gt 0 } 3000; $pos = $script:pos
    $out.open = "in view $((& $shown).Count) from $((& $shown)[0]), accessible rows $($pos.Count), last $($pos[-1])"
    $null = [W]::PostMessage($script:addr, 0x20A, [IntPtr]([int64]0xFF88 -shl 16), [IntPtr]::Zero); Start-Sleep -Milliseconds 300
    $out.wheel = "from $((& $shown)[0])"
    $null = [W]::PostMessage($script:addr, 0x100, [IntPtr]0x22, [IntPtr]::Zero); Start-Sleep -Milliseconds 200
    $null = [W]::PostMessage($script:addr, 0x100, [IntPtr]0x09, [IntPtr]::Zero); Start-Sleep -Milliseconds 300
    $out.pgdn = "bar '$(([SuggestAcc]::Text($script:addr) -split '\\')[-1])'"
    $null = [W]::SendText($script:addr, 0x0C, [IntPtr]::Zero, "$root\"); $null = [W]::SendMessage($script:addr, 0xB1, [IntPtr]($root.Length + 1), [IntPtr]($root.Length + 1))
    $null = [W]::PostMessage($script:addr, 0x102, [IntPtr][int][char]'f', [IntPtr]::Zero)
    $null = Wait-Until { (Get-SuggestPopup) -ne [IntPtr]::Zero } 3000; Start-Sleep -Milliseconds 400
    $pop = Get-SuggestPopup; $h = @(Get-SuggestRows $pop)[0].Height
    $null = [W]::PostMessage($pop, 0x201, [IntPtr]1, [IntPtr]((([int](1 + $h * 1.5)) -shl 16) -bor 10))
    $out.click = "went to '$(Get-Title $script:main)'=$(Wait-Until { (Get-Title $script:main) -eq 'f02' } 4000)"
    $d = ($out.GetEnumerator() | ForEach-Object { "$($_.Key): $($_.Value)" }) -join '; '
    $ok = $out.open -eq 'in view 10 from f01, accessible rows 15, last 15/15' -and $out.wheel -eq 'from f04' -and $out.pgdn -eq "bar 'f10'" -and $out.click -like '*=True'
    if ($ok) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh; Remove-Item $root -Recurse -Force -ErrorAction SilentlyContinue }
}

Run-Check 'suggest-searches' {
  # Down in the empty search box opens the past searches newest first, as a named list whose rows have a position.
  # Down highlights the first, Tab puts it in the box and closes the list with the box keeping the keyboard. Esc
  # with the list open closes only the list; the next Esc leaves the box. Enter on a highlighted row searches for it
  # and keeps it as the newest search.
  $root = New-SuggestDir 'suggest-keys'
  $out = [ordered]@{}
  try {
    if (-not (Launch-Suggest $root 'light' @('zebra', 'alpha', 'mango'))) { return @('FAIL', 'no main window') }
    $null = Send-Command 28
    $null = Wait-Until { Test-FocusEdit } 2000; $box = [SuggestAcc]::Focus($script:main)
    $key = { param($vk) $null = [W]::PostMessage($box, 0x100, [IntPtr]$vk, [IntPtr]::Zero); Start-Sleep -Milliseconds 300 }
    $open = { (Get-SuggestPopup) -ne [IntPtr]::Zero }
    & $key 0x28
    $null = Wait-Until $open 3000
    $pop = Get-SuggestPopup
    $out.order = if ($pop -ne [IntPtr]::Zero) { (@(Get-SuggestRows $pop | ForEach-Object { $_.Name }) -join ',') } else { '<no list>' }
    $out.list = if ($pop -ne [IntPtr]::Zero) { [SuggestAcc]::Self($pop) } else { '' }
    $script:pos = @(); if ($pop -ne [IntPtr]::Zero) { $null = Wait-Until { $script:pos = @(Get-UiaKids $pop | ForEach-Object { "$($_.Pos)/$($_.Size)" }); $script:pos.Count -gt 0 } 3000 }
    $out.pos = $script:pos -join ','
    & $key 0x28; & $key 0x09
    $out.tab = "box '$([SuggestAcc]::Text($box))' open=$(& $open) focus in box=$([SuggestAcc]::Focus($script:main) -eq $box)"
    $null = [W]::SendText($box, 0x0C, [IntPtr]::Zero, ''); Start-Sleep -Milliseconds 300
    & $key 0x28; $null = Wait-Until $open 2000
    & $key 0x1B
    $out.esc1 = "open=$(& $open) focus in box=$([SuggestAcc]::Focus($script:main) -eq $box)"
    & $key 0x1B
    $out.esc2 = "focus in box=$([SuggestAcc]::Focus($script:main) -eq $box)"
    $null = Send-Command 28; Start-Sleep -Milliseconds 300
    $null = [W]::SendText($box, 0x0C, [IntPtr]::Zero, ''); Start-Sleep -Milliseconds 300
    & $key 0x28; $null = Wait-Until $open 2000
    & $key 0x28; & $key 0x28; & $key 0x0D
    $searched = Wait-Until { (Get-Title $script:main).StartsWith('Search') } 5000
    $kept = Join-Path $script:fake 'filebox\searches.txt'
    $out.enter = "searched=$searched box '$([SuggestAcc]::Text($box))' newest kept '$(@(Get-Content $kept)[0])'"
    $d = ($out.GetEnumerator() | ForEach-Object { "$($_.Key): $($_.Value)" }) -join '; '
    $ok = $out.order -eq 'zebra,alpha,mango' -and $out.list -eq 'Suggestions|33' -and $out.pos -eq '1/3,2/3,3/3' -and $out.tab -eq "box 'zebra' open=False focus in box=True" -and
      $out.esc1 -eq 'open=False focus in box=True' -and $out.esc2 -eq 'focus in box=False' -and $out.enter -eq "searched=True box 'alpha' newest kept 'alpha'"
    if ($ok) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh; Remove-Item $root -Recurse -Force -ErrorAction SilentlyContinue }
}

Run-Check 'suggest-address-keys' {
  # In the address bar: Esc with the list open closes only the list (the bar keeps the keyboard); Down, Down, Enter
  # goes to the second suggestion; Tab completes the highlighted one into the bar without leaving it.
  $root = New-SuggestDir 'suggest-addr'
  $out = [ordered]@{}
  try {
    if (-not (Launch-Suggest $root 'light' $null)) { return @('FAIL', 'no main window') }
    $pop = Type-Address "$root\i" 'n'
    $box = $script:addr
    $key = { param($vk) $null = [W]::PostMessage($box, 0x100, [IntPtr]$vk, [IntPtr]::Zero); Start-Sleep -Milliseconds 300 }
    $open = { (Get-SuggestPopup) -ne [IntPtr]::Zero }
    $out.opened = $pop -ne [IntPtr]::Zero
    & $key 0x1B
    $out.esc = "open=$(& $open) focus in bar=$([SuggestAcc]::Focus($script:main) -eq $box)"
    $null = [W]::PostMessage($box, 0x102, [IntPtr][int][char]'d', [IntPtr]::Zero); $null = Wait-Until $open 3000
    & $key 0x28; & $key 0x09
    $out.tab = "bar '$(([SuggestAcc]::Text($box) -split '\\')[-1])' open=$(& $open) focus in bar=$([SuggestAcc]::Focus($script:main) -eq $box)"
    $null = [W]::SendText($box, 0x0C, [IntPtr]::Zero, "$root\i"); $null = [W]::SendMessage($box, 0xB1, [IntPtr]($root.Length + 2), [IntPtr]($root.Length + 2))
    $null = [W]::PostMessage($box, 0x102, [IntPtr][int][char]'n', [IntPtr]::Zero); $null = Wait-Until $open 3000
    & $key 0x28; & $key 0x28; & $key 0x0D
    $out.enter = "went to '$(Get-Title $script:main)'=$(Wait-Until { (Get-Title $script:main) -eq 'inner' } 4000)"
    $d = ($out.GetEnumerator() | ForEach-Object { "$($_.Key): $($_.Value)" }) -join '; '
    $ok = $out.opened -and $out.esc -eq 'open=False focus in bar=True' -and $out.tab -eq "bar 'index' open=False focus in bar=True" -and $out.enter -like '*=True'
    if ($ok) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh; Remove-Item $root -Recurse -Force -ErrorAction SilentlyContinue }
}

# Whether the main window has left the title `first` and landed: a place's own name, not the path shown while loading.
function Test-Landed($first) { $t = Get-Title $script:main; $t -ne $first -and $t -notmatch '\\' }
# Posts a click on row `i` of the drop-down `pop`, at `x` pixels from its edge.
function Click-SuggestRow($pop, $i, $x = 10) {
  $h = @(Get-SuggestRows $pop)[0].Height
  $null = [W]::PostMessage($pop, 0x201, [IntPtr]1, [IntPtr]((([int](1 + $h * $i + $h / 2)) -shl 16) -bor $x))
}

Run-Check 'suggest-click-focus' {
  # A click on a suggestion acts on that row at once, so the focus moving on right after it changes nothing: with the
  # folder `docs` focused in the list, a click on the suggestion `other` and Ctrl+E (the search box) at once after it
  # open `other`, never `docs`.
  $root = New-SuggestDir 'suggest-click'
  New-Item -ItemType Directory -Path (Join-Path $root 'docs') -Force | Out-Null
  try {
    if (-not (Launch-Suggest $root 'light' $null)) { return @('FAIL', 'no main window') }
    $first = Get-Title $script:main
    Select-Rows (Get-List $script:main) @('docs') 'docs'
    $pop = Type-Address "$root\o" 't'
    if ($pop -eq [IntPtr]::Zero) { return @('FAIL', 'no drop-down after typing in the address bar') }
    $rows = @(Get-SuggestRows $pop | ForEach-Object { Split-Path $_.Name -Leaf })
    Click-SuggestRow $pop 0
    $null = Send-Command 28
    $null = Wait-Until { Test-Landed $first } 4000
    Start-Sleep -Milliseconds 500
    $d = "rows [$($rows -join ', ')]; after the click and Ctrl+E: '$(Get-Title $script:main)'"
    if (($rows -join ',') -eq 'other' -and (Get-Title $script:main) -eq 'other') { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh; Remove-Item $root -Recurse -Force -ErrorAction SilentlyContinue }
}

Run-Check 'suggest-exact-name' {
  # A folder's own name taken from the address bar's drop-down opens as that path, never read again as typed text:
  # with ASTRA=converted, Down and Enter on `per%ASTRA%` open it, and so does a click, never its sibling `perconverted`.
  $root = Join-Path $env:TEMP "filebox-smoke-suggest-exact-$PID"
  foreach ($n in 'per%ASTRA%', 'perconverted') { New-Item -ItemType Directory -Path (Join-Path $root $n) -Force | Out-Null }
  $out = [ordered]@{}
  $env:ASTRA = 'converted'
  try {
    if (-not (Launch-Suggest $root 'light' $null)) { return @('FAIL', 'no main window') }
    $first = Get-Title $script:main
    $pop = Type-Address "$root\p" 'e'
    if ($pop -eq [IntPtr]::Zero) { return @('FAIL', 'no drop-down after typing in the address bar') }
    $out.rows = (@(Get-SuggestRows $pop | ForEach-Object { Split-Path $_.Name -Leaf }) -join ',')
    foreach ($vk in 0x28, 0x0D) { $null = [W]::PostMessage($script:addr, 0x100, [IntPtr]$vk, [IntPtr]::Zero); Start-Sleep -Milliseconds 300 }
    $null = Wait-Until { Test-Landed $first } 4000
    $out.enter = Get-Title $script:main
    Go-Address $root
    $null = Wait-Until { (Get-Title $script:main) -eq $first } 4000
    $pop = Type-Address "$root\p" 'e'
    if ($pop -ne [IntPtr]::Zero) { Click-SuggestRow $pop 0 }
    $null = Wait-Until { Test-Landed $first } 4000
    $out.click = Get-Title $script:main
    $d = ($out.GetEnumerator() | ForEach-Object { "$($_.Key): $($_.Value)" }) -join '; '
    $ok = $out.rows -eq 'per%ASTRA%,perconverted' -and $out.enter -eq 'per%ASTRA%' -and $out.click -eq 'per%ASTRA%'
    if ($ok) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Item Env:ASTRA -ErrorAction SilentlyContinue; Remove-Fresh; Remove-Item $root -Recurse -Force -ErrorAction SilentlyContinue }
}

Run-Check 'suggest-hover' {
  # The pointer marks the row under it, but Enter takes only a row the keys highlighted: with `ab` typed and the
  # pointer moved over `abc`, Enter opens `ab`.
  $root = Join-Path $env:TEMP "filebox-smoke-suggest-hover-$PID"
  foreach ($n in 'ab', 'abc') { New-Item -ItemType Directory -Path (Join-Path $root $n) -Force | Out-Null }
  try {
    if (-not (Launch-Suggest $root 'light' $null)) { return @('FAIL', 'no main window') }
    $first = Get-Title $script:main
    $pop = Type-Address "$root\a" 'b'
    if ($pop -eq [IntPtr]::Zero) { return @('FAIL', 'no drop-down after typing in the address bar') }
    $rows = @(Get-SuggestRows $pop | ForEach-Object { Split-Path $_.Name -Leaf })
    $h = @(Get-SuggestRows $pop)[0].Height
    foreach ($x in 12, 30, 48) { $null = [W]::PostMessage($pop, 0x200, [IntPtr]::Zero, [IntPtr]((([int](1 + $h * 1.5)) -shl 16) -bor $x)); Start-Sleep -Milliseconds 100 }
    $null = [W]::PostMessage($script:addr, 0x100, [IntPtr]0x0D, [IntPtr]::Zero)
    $null = Wait-Until { Test-Landed $first } 4000
    $d = "rows [$($rows -join ', ')]; Enter after the pointer moved over the second: '$(Get-Title $script:main)'"
    if (($rows -join ',') -eq 'ab,abc' -and (Get-Title $script:main) -eq 'ab') { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh; Remove-Item $root -Recurse -Force -ErrorAction SilentlyContinue }
}

Run-Check 'views-drop-mark' {
  # A drag over a folder row marks it (drawn as hovered); a file row, blank space, a refresh, a scroll, another tab and
  # leaving take the mark away. The drag is the list's own drop target driven by window messages (WM_APP+0x63).
  $dir = Join-Path $env:TEMP "filebox-smoke-dropmark-$PID"
  New-Item -ItemType Directory -Path (Join-Path $dir 'sub') -Force | Out-Null
  [IO.File]::WriteAllText((Join-Path $dir 'a.txt'), 'x')
  try {
    if (-not (Launch-Fresh $dir)) { return @('FAIL', 'no main window within 5 s') }
    $list = Get-List $script:main
    if (-not (Wait-Until { (Get-Count $script:main) -eq 2 } 5000)) { return @('FAIL', "no folder: '$(Get-Title $script:main)'") }
    $names = Get-RowNames $list
    $folder = [Array]::IndexOf($names, 'sub'); $file = 1 - $folder
    $at = { param($i) $r = [W]::ItemRect($list, $i); [IntPtr]((($r.L + 20) -band 0xFFFF) -bor ((([int](($r.T + $r.B) / 2)) -band 0xFFFF) -shl 16)) }
    $drag = { param($p) [int][W]::SendMessage($list, 0x8063, [IntPtr]0, $p) }
    $marked = { [int][W]::SendMessage($list, 0x8063, [IntPtr]2, [IntPtr]::Zero) - 1 }
    $out = [ordered]@{}
    $e = & $drag (& $at $folder); $out.folder = & $marked
    $null = & $drag (& $at $file); $out.file = & $marked
    $r = [W]::ItemRect($list, $file); $null = & $drag ([IntPtr]((($r.L + 20) -band 0xFFFF) -bor ((($r.B + 60) -band 0xFFFF) -shl 16))); $out.blank = & $marked
    $null = & $drag (& $at $folder); $out.again = & $marked
    $null = Send-Command 4; $null = Wait-Until { (& $marked) -lt 0 } 3000; $out.refresh = & $marked
    $null = Wait-Until { (Get-Count $script:main) -eq 2 } 3000
    $null = & $drag (& $at $folder); $out.again2 = & $marked
    $null = [W]::SendMessage($list, 0x1014, [IntPtr]0, [IntPtr]1); $out.scroll = & $marked
    $null = & $drag (& $at $folder); $out.again3 = & $marked
    $null = [W]::SendMessage($list, 0x8063, [IntPtr]1, [IntPtr]::Zero); $out.leave = & $marked
    $null = & $drag (& $at $folder); $out.again4 = & $marked
    $null = Send-Command 10; $null = Wait-Until { (& $marked) -lt 0 } 3000; $out.tab = & $marked
    $null = [W]::SendMessage($list, 0x8063, [IntPtr]1, [IntPtr]::Zero)
    $d = "effect $e; marked row: " + (($out.GetEnumerator() | ForEach-Object { "$($_.Key)=$($_.Value)" }) -join ' ') + " (folder row $folder)"
    $ok = $out.folder -eq $folder -and $out.file -lt 0 -and $out.blank -lt 0 -and $out.again -eq $folder -and $out.refresh -lt 0 -and $out.again2 -eq $folder -and $out.scroll -lt 0 -and $out.again3 -eq $folder -and $out.leave -lt 0 -and $out.again4 -eq $folder -and $out.tab -lt 0
    if ($e -gt 0 -and $ok) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh; Remove-Item $dir -Recurse -Force -ErrorAction SilentlyContinue }
}

Run-Check 'folder-menu-tabs' {
  # A folder's menu in the list has Open in new tab and Open in new window; a file's has neither. Open in new tab
  # keeps this tab and adds a background one.
  $dir = Join-Path $env:TEMP "filebox-smoke-tabs-$PID"
  New-Item -ItemType Directory -Path (Join-Path $dir 'subfolder') -Force | Out-Null
  Set-Content -Path (Join-Path $dir 'afile.txt') -Value 'x'
  try {
    if (-not (Launch-Fresh $dir)) { return @('FAIL', 'no main window within 5 s') }
    $list = Get-List $script:main
    if (-not (Wait-Until { (Get-Count $script:main) -eq 2 } 4000)) { return @('FAIL', "count=$(Get-Count $script:main)") }
    $seen = @()
    foreach ($row in 0, 1) {
      [W]::SetItemState($list, -1, 0, 3); [W]::SetItemState($list, $row, 3, 3)
      $name = [W]::ItemText($list, $row)
      $null = [W]::PostMessage($list, 0x7B, [IntPtr]0, [IntPtr](-1))
      if ((Wait-Menu 8000) -eq [IntPtr]::Zero) { return @('FAIL', "no context menu on '$name'") }
      $e = @([W]::MenuEntries($script:menu) | ForEach-Object { $_.TrimStart('*') })
      Close-Menu
      $seen += "'$name' [$($e -join ' | ')]"
      $tab = [Array]::IndexOf($e, 'Open in new tab'); $win = [Array]::IndexOf($e, 'Open in new window')
      if ($name -eq 'subfolder') { if ($tab -lt 1 -or $win -ne $tab + 1) { return @('FAIL', ($seen -join '; ')) } }
      elseif ($tab -ge 0 -or $win -ge 0) { return @('FAIL', ($seen -join '; ')) }
    }
    [W]::SetItemState($list, -1, 0, 3); [W]::SetItemState($list, 0, 3, 3)
    $orig = Get-Title $script:main
    $null = [W]::PostMessage($list, 0x7B, [IntPtr]0, [IntPtr](-1))
    if ((Wait-Menu 8000) -eq [IntPtr]::Zero) { return @('FAIL', 'no context menu for the pick') }
    $picked = Menu-Pick 'Open in new tab'
    Start-Sleep -Milliseconds 800
    $stayed = (Get-Title $script:main) -eq $orig
    $null = Send-Command 12
    $tab = Wait-Until { (Get-Title $script:main) -eq 'subfolder' } 3000
    $d = "$($seen -join '; '); Open in new tab: picked=$picked, stayed on '$orig'=$stayed, Ctrl+Tab -> '$(Get-Title $script:main)'=$tab"
    if ($picked -and $stayed -and $tab) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh; Remove-Item $dir -Recurse -Force -ErrorAction SilentlyContinue }
}

Run-Check 'send-to-zip' {
  # A file's menu, Send to > Compressed (zipped) folder, as a user picks it with the keys: the new zip comes up alone
  # selected with its name being edited, as in Explorer. Both entries are the shell's, in Windows' language: Send to is
  # the submenu that lists the zip target of the SendTo folder, by that target's own name.
  $dir = Join-Path $env:TEMP "filebox-smoke-zip-$PID"
  New-Item -ItemType Directory -Path $dir -Force | Out-Null
  Set-Content -Path (Join-Path $dir 'zipme.txt') -Value 'x'
  try {
    $sendTo = (New-Object -ComObject Shell.Application).NameSpace([Environment]::GetFolderPath('SendTo'))
    $zipName = @($sendTo.Items() | Where-Object { $_.Path -like '*.ZFSendToTarget' } | ForEach-Object Name)[0]
    if (-not $zipName) { return @('SKIP', 'no Compressed (zipped) folder in the SendTo folder') }
    if (-not (Launch-Fresh $dir)) { return @('FAIL', 'no main window within 5 s') }
    $list = Get-List $script:main
    if (-not (Wait-Until { (Get-Count $script:main) -eq 1 } 4000)) { return @('FAIL', "count=$(Get-Count $script:main)") }
    [W]::SetItemState($list, -1, 0, 3); [W]::SetItemState($list, 0, 3, 3)
    $null = [W]::PostMessage($list, 0x7B, [IntPtr]0, [IntPtr](-1))
    if (($root = Wait-Menu 8000) -eq [IntPtr]::Zero) { return @('FAIL', 'no context menu on zipme.txt') }
    $e = @([W]::MenuEntries($root) | ForEach-Object { $_ -replace '^\*', '' })
    # Each entry in turn, Right to open its submenu (Send to first where Windows speaks English), until one lists the zip.
    $order = @(@($e | Where-Object { $_ -eq 'Send to' }) + @($e | Where-Object { $_ -ne 'Send to' -and $_ -ne '-' }))
    $picked = $false
    foreach ($name in $order) {
      $script:menu = $root
      $k = [Array]::IndexOf($e, $name)
      for ($n = 0; $n -le 2 * $e.Count -and @([W]::MenuEntries($root))[$k] -notlike '[*]*'; $n++) { $null = [W]::PostMessage($root, 0x100, [IntPtr]0x28, [IntPtr]::Zero); Start-Sleep -Milliseconds 30 }
      $null = [W]::PostMessage($root, 0x100, [IntPtr]0x27, [IntPtr]::Zero)
      if (-not (Wait-Until { $script:menu = [W]::VisibleOfProcess([uint32]$script:cur.Id, '#32768'); $script:menu -ne $root } 1500)) { continue }
      if (@([W]::MenuEntries($script:menu) | ForEach-Object { $_ -replace '^\*', '' }) -contains $zipName) { $picked = Menu-Pick $zipName; break }
      $null = [W]::PostMessage($script:menu, 0x100, [IntPtr]0x25, [IntPtr]::Zero)
      $null = Wait-Until { [W]::VisibleOfProcess([uint32]$script:cur.Id, '#32768') -eq $root } 1500
    }
    if (-not $picked) { $script:menu = $root; Close-Menu; return @('FAIL', "no submenu of [$($e -join ' | ')] lists '$zipName'") }
    $made = Wait-Until { @(Get-ChildItem -LiteralPath $dir -Filter *.zip).Count -eq 1 } 10000
    $script:edit = [IntPtr]::Zero
    $editing = Wait-Until { $script:edit = [W]::SendMessage($list, 0x1018, [IntPtr]::Zero, [IntPtr]::Zero); $script:edit -ne [IntPtr]::Zero } 8000
    $rows = Get-RowNames $list
    $sel = @(Get-SelectedRows $list | ForEach-Object { $rows[$_] })
    $editText = if ($editing) { Get-Title $script:edit } else { '' }
    if ($editing) { $null = [W]::PostMessage($script:edit, 0x100, [IntPtr]0x1B, [IntPtr]::Zero) }
    $d = "'$zipName' picked; zip on disk=$made ($(@(Get-ChildItem -LiteralPath $dir | ForEach-Object Name) -join ', ')); selected [$($sel -join ', ')]; label edit open=$editing reading '$editText'"
    if ($made -and $editing -and $sel.Count -eq 1 -and $sel[0] -like '*.zip') { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh; Remove-Item $dir -Recurse -Force -ErrorAction SilentlyContinue }
}

Run-Check 'desktop-send-to-zip' {
  # The same on Explorer's desktop with the --desktop helper (#119): its menu, opened as Shift+F10 opens it (the
  # helper's own key-menu message) and picked by keys, leaves the new zip alone selected with its name being edited.
  if (-not $UserState) { return @('SKIP', "writes a file and its zip to this account's Desktop: needs -UserState") }
  if ([W]::FindWindow('FileboxDesktop', [NullString]::Value) -ne [IntPtr]::Zero) { return @('SKIP', 'a desktop helper already runs in this session') }
  # A $null title would arrive as "" and match no window.
  $tops = @([W]::FindWindow('Progman', [NullString]::Value)); $w = [IntPtr]::Zero
  while (($w = [W]::FindWindowEx([IntPtr]::Zero, $w, 'WorkerW', [NullString]::Value)) -ne [IntPtr]::Zero) { $tops += $w }
  $views = @($tops | ForEach-Object { [W]::FindWindowEx($_, [IntPtr]::Zero, 'SHELLDLL_DefView', [NullString]::Value) } | Where-Object { $_ -ne [IntPtr]::Zero })
  $list = if ($views) { [W]::FindWindowEx($views[0], [IntPtr]::Zero, 'SysListView32', [NullString]::Value) } else { [IntPtr]::Zero }
  if ($list -eq [IntPtr]::Zero) { return @('SKIP', 'no Explorer desktop in this session') }
  $sendTo = (New-Object -ComObject Shell.Application).NameSpace([Environment]::GetFolderPath('SendTo'))
  $zipName = @($sendTo.Items() | Where-Object { $_.Path -like '*.ZFSendToTarget' } | ForEach-Object Name)[0]
  if (-not $zipName) { return @('SKIP', 'no Compressed (zipped) folder in the SendTo folder') }
  # An extension no program claims: Explorer shows it even with extensions hidden, so the file and its zip differ.
  $name = "filebox-smoke-zip-$PID"; $desk = [Environment]::GetFolderPath('Desktop')
  $file = Join-Path $desk "$name.zqsmoke"; $zip = Join-Path $desk "$name.zip"
  $script:fake = Join-Path $env:TEMP "filebox-smoke-appdata-$PID"; $sent = $false
  try {
    Set-Content -LiteralPath $file -Value 'x'; New-Profile $script:fake
    $appdata = $env:APPDATA; try { $env:APPDATA = $script:fake; $script:cur = Start-App '--desktop' } finally { $env:APPDATA = $appdata }
    if (-not (Wait-Until { ($script:helper = [W]::FindOfProcess([uint32]$script:cur.Id, 'FileboxDesktop')) -ne [IntPtr]::Zero } 5000)) { return @('FAIL', 'no helper window within 5 s') }
    if (-not (Wait-Until { (Get-RowNames $list) -contains "$name.zqsmoke" } 8000)) { return @('FAIL', "the desktop does not list $name.zqsmoke") }
    $row = [Array]::IndexOf((Get-RowNames $list), "$name.zqsmoke")
    # To the list, row -1 means every row: never select, and never send, the account's whole Desktop.
    if ($row -lt 0) { return @('FAIL', "the desktop stopped listing $name.zqsmoke") }
    [W]::SetItemState($list, -1, 0, 3); [W]::SetItemState($list, $row, 3, 3)
    $picked = Get-SelectedRows $list
    if ($picked.Count -ne 1 -or (Get-RowNames $list)[$picked[0]] -ne "$name.zqsmoke") { return @('FAIL', 'the scratch file is not the only selected item') }
    $null = [W]::PostMessage($script:helper, 0x8062, $list, [IntPtr]::Zero)
    if (($script:menu = Wait-Menu 8000) -eq [IntPtr]::Zero) { return @('FAIL', 'no helper menu') }
    $root = $script:menu; $e = @([W]::MenuEntries($root) | ForEach-Object { $_ -replace '^\*', '' }); $k = [Array]::IndexOf($e, 'Send to')
    if ($k -lt 0) { Close-Menu; return @('SKIP', "no 'Send to' in [$($e -join ' | ')] (not English Windows)") }
    for ($n = 0; $n -le 2 * $e.Count -and @([W]::MenuEntries($root))[$k] -notlike '[*]*'; $n++) { $null = [W]::PostMessage($root, 0x100, [IntPtr]0x28, [IntPtr]::Zero); Start-Sleep -Milliseconds 30 }
    $null = [W]::PostMessage($root, 0x100, [IntPtr]0x27, [IntPtr]::Zero)
    $null = Wait-Until { $script:menu = [W]::VisibleOfProcess([uint32]$script:cur.Id, '#32768'); $script:menu -ne $root } 1500
    if (-not (Menu-Pick $zipName)) { $script:menu = $root; Close-Menu; return @('FAIL', "Send to does not list '$zipName'") }
    $sent = $true; $made = Wait-Until { Test-Path -LiteralPath $zip } 10000
    $editing = Wait-Until { ($script:edit = [W]::SendMessage($list, 0x1018, [IntPtr]::Zero, [IntPtr]::Zero)) -ne [IntPtr]::Zero } 8000
    $rows = Get-RowNames $list; $sel = @(Get-SelectedRows $list | ForEach-Object { $rows[$_] })
    if ($editing) { $null = [W]::PostMessage($script:edit, 0x100, [IntPtr]0x1B, [IntPtr]::Zero) }
    $d = "'$zipName' picked; zip on disk=$made; selected [$($sel -join ', ')]; label edit open=$editing"
    if ($made -and $editing -and $sel.Count -eq 1 -and ($sel[0] -eq $name -or $sel[0] -eq "$name.zip")) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally {
    Stop-App $script:cur; Remove-Item $script:fake -Recurse -Force -ErrorAction SilentlyContinue
    # A zip Explorer is still writing would land on the Desktop after this: wait for it before removing both.
    if ($sent) { $null = Wait-Until { Test-Path -LiteralPath $zip } 10000 }
    Start-Sleep -Milliseconds 300; Remove-Item -LiteralPath $file, $zip -Force -ErrorAction SilentlyContinue
  }
}

Run-Check 'search-options-narrow' {
  # Narrow at 225 % text size with the extra Search options command. Each live command is either in bounds
  # or represented by More, never clipped. Widening restores every command's hit target.
  if (-not ('FileboxSmoke.Move' -as [type])) { Add-Type -Namespace FileboxSmoke -Name Move -MemberDefinition '[DllImport("user32.dll")] public static extern bool MoveWindow(IntPtr h, int x, int y, int w, int hh, bool repaint);' }
  $dir = Join-Path $env:TEMP "filebox-smoke-narrow-$PID"
  New-Item -ItemType Directory -Path $dir -Force | Out-Null
  Set-Content -Path (Join-Path $dir 'zqnarrow1.txt') -Value 'x'
  try {
    $env:FILEBOX_TEXT_SCALE = '225'
    try { if (-not (Launch-Fresh $dir)) { return @('FAIL', 'no main window within 5 s') } } finally { Remove-Item Env:FILEBOX_TEXT_SCALE -ErrorAction SilentlyContinue }
    $null = [FileboxSmoke.Move]::MoveWindow($script:main, 20, 20, 1500, 700, $true)
    $null = Wait-Until { (Get-Count $script:main) -eq 1 } 4000
    $box = [W]::VisibleEdit($script:main)
    $null = [W]::SendText($box, 0x0C, [IntPtr]::Zero, 'zqnarrow')
    $null = [W]::PostMessage($box, 0x100, [IntPtr]0x0D, [IntPtr]::Zero)
    if (-not (Wait-Until { (Get-Title $script:main).StartsWith('Search') -and (Get-Count $script:main) -eq 1 } 8000)) { return @('FAIL', "no result: '$(Get-Title $script:main)'") }
    $bar = Get-CmdBar
    $names = [ordered]@{ '41'='New folder or file...'; '42'='Cut'; '43'='Copy'; '44'='Paste'; '45'='Rename'; '49'='Share'; '46'='Delete'; '47'='Sort...'; '48'='View and panes...'; '90'='Auto view by folder contents'; '25'='Details'; '26'='Grid view (large icons)'; '92'='Columns'; '91'='View settings'; '81'='Search options...'; '18'='More'; '24'='Preview pane' }
    $at = {
      $r = New-Object W+RECT; $null = [W]::GetClientRect($bar, [ref]$r)
      $c = @{}; foreach ($cmd in $names.Keys) { $c[$cmd] = [int][W]::SendMessage($bar, 0x8045, [IntPtr][int]$cmd, [IntPtr]::Zero) }
      @{ width = $r.R; centers = $c }
    }
    $dpi = [W]::GetDpiForWindow($script:main)
    $null = [FileboxSmoke.Move]::MoveWindow($script:main, 20, 20, [int](640*$dpi/96), 700, $true); Start-Sleep -Milliseconds 400
    $narrow = & $at
    if ($env:FILEBOX_SHOT) { $s = Get-WindowBitmap $script:main; $s.Save($env:FILEBOX_SHOT); $s.Dispose() }
    $overflow = @($names.Keys | Where-Object { $narrow.centers[$_] -eq -1 -and (Get-ButtonState $bar ([int]$_)) -ge 0 })
    $inside = @($names.Keys | Where-Object { $narrow.centers[$_] -ge 0 -and $narrow.centers[$_] -lt $narrow.width })
    if ($narrow.centers['18'] -lt 0 -or $narrow.centers['18'] -ge $narrow.width) { return @('FAIL', 'More is outside the bar') }
    Click-Button $bar 18; $menu = (Wait-Menu 3000) -ne [IntPtr]::Zero
    $missing = @($overflow); $dispatch = $false
    if ($menu) {
      $e = @([W]::MenuEntries($script:menu) | ForEach-Object { $_.TrimStart('*') })
      $missing = @($overflow | Where-Object { $e -notcontains $names[$_] })
      # Pick the overflowed View settings through the real More dispatch,
      # not its accelerator. The existing View settings dialog must open.
      if ($overflow -contains '91' -and (Menu-Pick $names['91'])) {
        $script:dlg = [IntPtr]::Zero
        $dispatch = Wait-Until { $script:dlg = [W]::VisibleOfProcess([uint32]$script:cur.Id, 'FileboxFolderOptions'); $script:dlg -ne [IntPtr]::Zero } 5000
        if ($dispatch) { $null = [W]::PostMessage($script:dlg, 0x10, [IntPtr]::Zero); $dispatch = Wait-Until { [W]::VisibleOfProcess([uint32]$script:cur.Id, 'FileboxFolderOptions') -eq [IntPtr]::Zero } 3000 }
      } else { Close-Menu }
    }
    $null = [FileboxSmoke.Move]::MoveWindow($script:main, 20, 20, [int](1500*$dpi/96), 700, $true); Start-Sleep -Milliseconds 400
    $wide = & $at
    $restored = @($names.Keys | Where-Object { $wide.centers[$_] -ge 0 -and $wide.centers[$_] -lt $wide.width }).Count
    $d = "narrow bar $($narrow.width) px, $($inside.Count) in bounds; overflow [$($overflow -join ',')] missing from More [$($missing -join ',')]; View settings dispatch=$dispatch; wide $($wide.width) px, $restored restored"
    if ($overflow.Count -gt 0 -and ($inside.Count+$overflow.Count) -eq $names.Count -and $menu -and $missing.Count -eq 0 -and $dispatch -and $restored -eq $names.Count) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh; Remove-Item $dir -Recurse -Force -ErrorAction SilentlyContinue }
}

Run-Check 'search-options' {
  # The Search options button (command 81) shows only for search results. Current folder only keeps the root's
  # own match and drops the one in a subfolder, with no text added to the box.
  $dir = Join-Path $env:TEMP "filebox-smoke-scope-$PID"
  New-Item -ItemType Directory -Path (Join-Path $dir 'inner') -Force | Out-Null
  Set-Content -Path (Join-Path $dir 'zqscope1.txt') -Value 'x'; Set-Content -Path (Join-Path $dir 'inner\zqscope2.txt') -Value 'x'
  try {
    if (-not (Launch-Fresh $dir)) { return @('FAIL', 'no main window within 5 s') }
    $bar = Get-CmdBar
    if (-not (Wait-Until { (Get-Count $script:main) -eq 2 } 4000)) { return @('FAIL', "count=$(Get-Count $script:main)") }
    $before = Get-ButtonState $bar 81
    $box = [W]::VisibleEdit($script:main)
    $null = [W]::SendText($box, 0x0C, [IntPtr]::Zero, 'zqscope')
    $null = [W]::PostMessage($box, 0x100, [IntPtr]0x0D, [IntPtr]::Zero)
    if (-not (Wait-Until { (Get-Title $script:main).StartsWith('Search') -and (Get-Count $script:main) -eq 2 } 8000)) { return @('FAIL', "no deep result: '$(Get-Title $script:main)' count=$(Get-Count $script:main)") }
    $during = Get-ButtonState $bar 81
    Click-Button $bar 81
    if ((Wait-Menu 5000) -eq [IntPtr]::Zero) { return @('FAIL', 'Search options showed no menu') }
    $e = @([W]::MenuEntries($script:menu) | ForEach-Object { $_.TrimStart('*') })
    $has = ($e -contains 'Current folder only') -and ($e -contains 'All subfolders') -and ($e -contains 'Kind') -and ($e -contains 'Date modified') -and ($e -contains 'Size')
    $null = Menu-Pick 'Current folder only'
    $shallow = Wait-Until { (Get-Count $script:main) -eq 1 } 8000
    $text = Get-Title $box
    $null = Go-Address $dir
    $left = Wait-Until { -not (Get-Title $script:main).StartsWith('Search') } 3000
    $after = Get-ButtonState $bar 81
    $d = "button state: folder=$before, search=$during, folder again=$after; menu [$($e -join ' | ')]; Current folder only -> count $(Get-Count $script:main) (want 1)=$shallow, box '$text'"
    if ($before -eq -1 -and $during -ne -1 -and $has -and $shallow -and $left -and $after -eq -1) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh; Remove-Item $dir -Recurse -Force -ErrorAction SilentlyContinue }
}

Run-Check 'crumb-menu' {
  # A context menu on the breadcrumb (the Menu key / Shift+F10 send WM_CONTEXTMENU with -1): Copy address and Edit address.
  try {
    if (-not (Launch-Fresh 'C:\Windows')) { return @('FAIL', 'no main window within 5 s') }
    Wait-Until { (Get-Count $script:main) -ge 1 } 3000 | Out-Null
    $crumbs = [W]::FindWindowEx($script:main, [IntPtr]::Zero, 'FileboxCrumbs', $null)
    if ($crumbs -eq [IntPtr]::Zero) { return @('FAIL', 'no FileboxCrumbs window') }
    $null = [W]::PostMessage($crumbs, 0x7B, [IntPtr]0, [IntPtr](-1))
    if ((Wait-Menu 5000) -eq [IntPtr]::Zero) { return @('FAIL', 'no popup menu on the breadcrumb') }
    $e = @([W]::MenuEntries($script:menu) | ForEach-Object { $_.TrimStart('*') })
    $has = ($e -contains 'Copy address') -and ($e -contains 'Edit address')
    $null = Menu-Pick 'Edit address'
    $edit = Wait-Until { [W]::VisibleEdit($script:main) -ne [IntPtr]::Zero } 3000
    $d = "menu [$($e -join ' | ')]; Edit address showed the address box=$edit"
    if ($has -and $edit) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh }
}

Run-Check 'columns-filter' {
  # Filter by Type from the Sort menu: the values, a pick, "4 of 6 items", the popup back at once with Clear filter,
  # F5 keeps it, Up and Back clear it; a click in the header's last 20 px opens the values.
  $dir = New-TypesDir 'filebox-smoke-filter'
  try {
    if (-not (Launch-Fresh $dir)) { return @('FAIL', 'no main window') }
    if (-not (Wait-Until { (Get-Count $script:main) -eq 6 } 5000)) { return @('FAIL', "count=$(Get-Count $script:main)") }
    $ns = (New-Object -ComObject Shell.Application).NameSpace($dir)
    $typeTitle = $ns.GetDetailsOf($null, 2); $txtType = $ns.GetDetailsOf($ns.ParseName('a1.txt'), 2)
    Click-Button (Get-CmdBar) 47
    $null = Wait-Menu 2000
    $hasEntry = Menu-Pick "Filter by $typeTitle"
    Start-Sleep -Milliseconds 500; $null = Wait-Menu 2000
    $values = @([W]::MenuEntries($script:menu))
    $null = Menu-Pick $txtType
    $four = Wait-Until { (Get-Count $script:main) -eq 4 } 3000
    $status = Get-Status
    Start-Sleep -Milliseconds 500; $null = Wait-Menu 1500
    $clear = @([W]::MenuEntries($script:menu)) -contains 'Clear filter'
    Close-Menu
    $null = Send-Command 4; Start-Sleep -Milliseconds 1000
    $f5 = (Get-Count $script:main) -eq 4 -and (Get-Status) -eq '4 of 6 items'
    $t0 = Get-Title $script:main
    # Up has landed when the status bar counts the parent's items: the title changes when the load starts, and Back
    # during a load cancels it and returns to the filtered folder.
    $null = Send-Command 3; $null = Wait-Until { (Get-Title $script:main) -ne $t0 -and (Get-Status) -match '^\d+ items?$' } 4000
    $null = Send-Command 1
    $cleared = Wait-Until { (Get-Title $script:main) -eq $t0 -and (Get-Count $script:main) -eq 6 -and (Get-Status) -eq '6 items' } 5000
    $list = Get-List $script:main; $hdr = [W]::FindWindowEx($list, [IntPtr]::Zero, 'SysHeader32', $null)
    $r = Hdr-Rect $hdr 2; $at = [IntPtr](([int](($r.T + $r.B) / 2) -shl 16) -bor ($r.R - 10))
    $null = [W]::PostMessage($hdr, 0x201, [IntPtr]1, $at); $null = [W]::PostMessage($hdr, 0x202, [IntPtr]0, $at)
    $zone = (Wait-Menu 2000) -ne [IntPtr]::Zero
    if ($zone) { Close-Menu }
    $d = "Filter by $typeTitle in the Sort menu=$hasEntry, values '$($values -join ' / ')', count 4=$four status '$status', popup reopened with Clear filter=$clear, F5 keeps it=$f5, Up and Back clear it=$cleared (status '$(Get-Status)'), header zone click opens the values=$zone"
    if ($hasEntry -and $values.Count -eq 2 -and $four -and $status -eq '4 of 6 items' -and $clear -and $f5 -and $cleared -and $zone) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh; Remove-Item (Split-Path $dir) -Recurse -Force -ErrorAction SilentlyContinue }
}

Run-Check 'show-in-folder-filtered' {
  # A file a column filter holds back: the filter goes and the file is selected. Then a new folder whose name is being
  # typed: the request drops the typing, and the folder keeps the name it was made with.
  $dir = New-TypesDir 'filebox-smoke-showfilter'
  try {
    $env:FILEBOX_FOLDER_HANDLER = '1'
    try { if (-not (Launch-Fresh $dir)) { return @('FAIL', 'no main window') } } finally { Remove-Item Env:FILEBOX_FOLDER_HANDLER -ErrorAction SilentlyContinue }
    $mine = { [W]::ShownAt($dir) -eq $script:main }
    if (-not (Wait-Until { (Get-Count $script:main) -eq 6 -and (& $mine) } 5000)) { return @('FAIL', "count=$(Get-Count $script:main) listed=$(& $mine)") }
    $list = Get-List $script:main
    $picked = { $rows = Get-RowNames $list; ((Get-SelectedRows $list) | ForEach-Object { [IO.Path]::GetFileNameWithoutExtension($rows[$_]) }) -join ',' }
    $ns = (New-Object -ComObject Shell.Application).NameSpace($dir)
    Click-Button (Get-CmdBar) 47; $null = Wait-Menu 2000
    $null = Menu-Pick "Filter by $($ns.GetDetailsOf($null, 2))"; Start-Sleep -Milliseconds 500; $null = Wait-Menu 2000
    $null = Menu-Pick $ns.GetDetailsOf($ns.ParseName('a1.txt'), 2)
    $filtered = Wait-Until { (Get-Count $script:main) -eq 4 } 3000
    Start-Sleep -Milliseconds 500; if ((Wait-Menu 1500) -ne [IntPtr]::Zero) { Close-Menu }
    if (-not $filtered -or -not (& $mine)) { return @('FAIL', "filtered=$filtered count=$(Get-Count $script:main)") }
    $null = [W]::ShowItems($dir, [string[]]@('b2.md'))
    $shown = Wait-Until { (Get-Count $script:main) -eq 6 -and (& $picked) -eq 'b2' } 3000
    $d = "filtered=$filtered; asked b2: count $(Get-Count $script:main) selected $(& $picked)"
    $null = Send-Command 53
    $script:edit = [IntPtr]::Zero
    $typing = Wait-Until { $script:edit = [W]::SendMessage($list, 0x1018, [IntPtr]::Zero, [IntPtr]::Zero); $script:edit -ne [IntPtr]::Zero } 5000
    $made = @(Get-ChildItem $dir -Directory | ForEach-Object { $_.Name })
    if ($typing) { $null = [W]::SendText($script:edit, 0x0C, [IntPtr]::Zero, 'half') }
    if (& $mine) { $null = [W]::ShowItems($dir, [string[]]@('c1.log')) }
    $next = Wait-Until { (& $picked) -eq 'c1' } 3000
    Start-Sleep -Milliseconds 500
    $now = @(Get-ChildItem $dir -Directory | ForEach-Object { $_.Name })
    $d += "; new folder typing=$typing made '$($made -join ',')', asked c1: selected $(& $picked), folders now '$($now -join ',')'"
    if ($shown -and $typing -and $next -and $made.Count -eq 1 -and "$made" -eq "$now") { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh; Remove-Item (Split-Path $dir) -Recurse -Force -ErrorAction SilentlyContinue }
}

Run-Check 'columns-menu' {
  # The header menu: Size column to fit first (over a column), Size all columns to fit, the columns, More...; More opens
  # Choose Details, Name cannot be unchecked, Enter applies and the new column shows in the header menu, checked.
  $dir = New-TypesDir 'filebox-smoke-cols'
  try {
    if (-not (Launch-Fresh $dir)) { return @('FAIL', 'no main window') }
    if (-not (Wait-Until { (Get-Count $script:main) -eq 6 } 5000)) { return @('FAIL', "count=$(Get-Count $script:main)") }
    $list = Get-List $script:main; $hdr = [W]::FindWindowEx($list, [IntPtr]::Zero, 'SysHeader32', $null)
    $nameTitle = (New-Object -ComObject Shell.Application).NameSpace($dir).GetDetailsOf($null, 0)
    $n0 = [int][W]::SendMessage($hdr, 0x1200, [IntPtr]::Zero, [IntPtr]::Zero)
    $null = [W]::SendMessage($list, 0x101E, [IntPtr]2, [IntPtr]300)
    $w0 = (0..($n0 - 1) | ForEach-Object { Col-Width $list $_ })
    Right-Click-Header $list $hdr 2; $null = Wait-Menu 2000
    $e = @([W]::MenuEntries($script:menu)); $checks = [P]::Checks($script:menu)
    $shape = $e[0] -eq 'Size column to fit' -and $e[1] -eq 'Size all columns to fit' -and $e[2] -eq '-' -and $e[$e.Count - 2] -eq '-' -and $e[$e.Count - 1] -eq 'More...'
    $shown = ($checks.ToCharArray() | Where-Object { $_ -eq 'x' }).Count -eq $n0
    $null = Menu-Pick 'Size column to fit'; Start-Sleep -Milliseconds 800
    $w1 = (0..($n0 - 1) | ForEach-Object { Col-Width $list $_ })
    $one = $w1[2] -lt 300 -and $w1[0] -eq $w0[0] -and $w1[1] -eq $w0[1]
    $null = [W]::SendMessage($list, 0x101E, [IntPtr]2, [IntPtr]300); $null = [W]::SendMessage($list, 0x101E, [IntPtr]1, [IntPtr]400)
    Right-Click-Header $list $hdr 0; $null = Wait-Menu 2000
    $null = Menu-Pick 'Size all columns to fit'; Start-Sleep -Milliseconds 800
    $all = (Col-Width $list 1) -lt 400 -and (Col-Width $list 2) -lt 300
    Right-Click-Header $list $hdr 1; $null = Wait-Menu 2000
    $menuTitles = @([W]::MenuEntries($script:menu))
    $null = Menu-Pick 'More...'
    $null = Wait-Until { $script:dlg = [W]::VisibleOfProcess([uint32]$script:cur.Id, 'FileboxDetails'); $script:dlg -ne [IntPtr]::Zero } 5000
    $dlg = $script:dlg
    if ($dlg -eq [IntPtr]::Zero) { return @('FAIL', "no Choose Details window; menu '$($e -join ' / ')'") }
    $dl = [W]::FindWindowEx($dlg, [IntPtr]::Zero, 'SysListView32', $null)
    $cnt = [int][W]::SendMessage($dl, 0x1004, [IntPtr]::Zero, [IntPtr]::Zero)
    $img = { param($i) ([int][W]::SendMessage($dl, 0x102C, [IntPtr]$i, [IntPtr]0xF000) -shr 12) }
    $firstShown = (0..($n0 - 1) | Where-Object { (& $img $_) -eq 2 }).Count -eq $n0
    $target = -1
    for ($i = 0; $i -lt $cnt; $i++) { if ((& $img $i) -ne 2 -and ($menuTitles -notcontains ([W]::ItemText($dl, $i)))) { $target = $i; break } }
    $extra = [W]::ItemText($dl, $target)
    $nameRow = 0; for ($i = 0; $i -lt $cnt; $i++) { if ([W]::ItemText($dl, $i) -eq $nameTitle) { $nameRow = $i; break } }
    [W]::SetItemState($dl, -1, 0, 3); [W]::SetItemState($dl, $nameRow, 3, 3)
    $null = [W]::PostMessage($dl, 0x100, [IntPtr]0x20, [IntPtr]::Zero); Start-Sleep -Milliseconds 250
    $nameStays = (& $img $nameRow) -eq 2
    [W]::SetItemState($dl, -1, 0, 3); [W]::SetItemState($dl, $target, 3, 3)
    $null = [W]::PostMessage($dl, 0x100, [IntPtr]0x20, [IntPtr]::Zero); Start-Sleep -Milliseconds 250
    $ticked = (& $img $target) -eq 2
    $null = [W]::PostMessage($dl, 0x100, [IntPtr]0x0D, [IntPtr]::Zero)
    $closed = Wait-Until { [W]::VisibleOfProcess([uint32]$script:cur.Id, 'FileboxDetails') -eq [IntPtr]::Zero } 3000
    $added = Wait-Until { [int][W]::SendMessage($hdr, 0x1200, [IntPtr]::Zero, [IntPtr]::Zero) -eq ($n0 + 1) } 3000
    Right-Click-Header $list $hdr 1; $null = Wait-Menu 2000
    $e2 = @([W]::MenuEntries($script:menu)); $c2 = [P]::Checks($script:menu)
    $at = [Array]::IndexOf($e2, $extra)
    $listed = $at -ge 0 -and $c2[$at] -eq 'x'
    Close-Menu
    $d = "menu shape=$shape, shown ones checked=$shown, fit one only that column=$one, fit all=$all; dialog $cnt rows, shown first and checked=$firstShown, Name stays checked=$nameStays, '$extra' ticked=$ticked, Enter closed=$closed, columns $n0 -> $($n0 + 1)=$added, header menu lists it checked=$listed"
    if ($shape -and $shown -and $one -and $all -and $firstShown -and $nameStays -and $ticked -and $closed -and $added -and $listed) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh; Remove-Item (Split-Path $dir) -Recurse -Force -ErrorAction SilentlyContinue }
}

# ---- what each folder remembers (folders.txt) ----
function New-ViewDir($name) {
  $dir = Join-Path $env:TEMP "$name-$PID"
  Remove-Item $dir -Recurse -Force -ErrorAction SilentlyContinue
  New-Item -ItemType Directory -Path $dir -Force | Out-Null
  foreach ($n in 'a1.txt', 'a2.txt', 'a3.txt', 'b1.md', 'b2.md', 'c1.log') { Set-Content -Path (Join-Path $dir $n) -Value 'x' }
  $dir
}
# What the list shows, in one line: the view (LVM_GETVIEW) and in the icon and tile views the first icon's width
# (which icon size), groups on (LVM_ISGROUPVIEWENABLED), and in Details the column widths in display order.
function Get-ViewState($list) {
  $v = [int][W]::SendMessage($list, 0x108F, [IntPtr]::Zero, [IntPtr]::Zero)
  $widths = @(); $size = '-'
  if ($v -eq 1) {
    $n = [int][W]::SendMessage([W]::FindWindowEx($list, [IntPtr]::Zero, 'SysHeader32', $null), 0x1200, [IntPtr]::Zero, [IntPtr]::Zero)
    if ($n -gt 0) { $order = $null; $null = [P]::Call($list, 0x103B, $n, (New-Object int[] $n), [ref]$order); $widths = @($order | ForEach-Object { Col-Width $list $_ }) }
  } elseif ($v -eq 0 -or $v -eq 4) { $icon = Get-Rect $list 0x100E 0 1; $size = $icon.R - $icon.L }
  "view=$v/$size groups=$([int][W]::SendMessage($list, 0x10AF, [IntPtr]::Zero, [IntPtr]::Zero)) widths=$($widths -join ',') end"
}
# Folder $dir's line in the scratch profile's folders.txt, by its leaf name (the shell may spell %TEMP% longer); ''.
function Get-FolderLine($dir) {
  $f = Join-Path $script:fake 'filebox\folders.txt'
  if (-not (Test-Path $f)) { return '' }
  $leaf = Split-Path $dir -Leaf
  $l = @([IO.File]::ReadAllLines($f) | Where-Object { $_ -like "*\$leaf" }); if ($l.Count) { $l[0] } else { '' }
}
# Closes the window as its close box does (WM_CLOSE, which saves on the way out) and waits for the process.
function Close-App($p = $script:cur, $m = $script:main) { $null = [W]::PostMessage($m, 0x10, [IntPtr]::Zero, [IntPtr]::Zero); $null = $p.WaitForExit(5000) }
# Starts the app again on the scratch profile the last Launch-Fresh made.
function Relaunch($arg) { $appdata = $env:APPDATA; try { $env:APPDATA = $script:fake; Launch $arg } finally { $env:APPDATA = $appdata } }
# The active tab goes to $dir; waits for its title and its $n rows.
function Go-Folder($dir, $n) {
  $leaf = Split-Path $dir -Leaf
  Go-Address $dir
  Wait-Until { (Get-Title $script:main) -like "$leaf*" -and (Get-Count $script:main) -eq $n } 5000
}
# Two Get-ViewState lines agree: everything equal, the widths within 1 px (they are kept in 96-DPI pixels).
function Same-State($x, $y) {
  $re = '^(.*) widths=([^ ]*) (.*)$'
  if ($x -notmatch $re) { return $false }; $xa = $Matches[1]; $xw = $Matches[2]; $xr = $Matches[3]
  if ($y -notmatch $re) { return $false }; $ya = $Matches[1]; $yw = $Matches[2]; $yr = $Matches[3]
  $xs = @($xw -split ',' | Where-Object { $_ }); $ys = @($yw -split ',' | Where-Object { $_ })
  if ($xa -ne $ya -or $xr -ne $yr -or $xs.Count -ne $ys.Count) { return $false }
  for ($i = 0; $i -lt $xs.Count; $i++) { if ([Math]::Abs([int]$xs[$i] - [int]$ys[$i]) -gt 1) { return $false } }
  $true
}
# A shell column's title in this Windows' display language (1 Size, 2 Type, 3 Date modified).
function Col-Title($dir, $i) { (New-Object -ComObject Shell.Application).NameSpace($dir).GetDetailsOf($null, $i) }
function Sort-Pick($pattern) { $null = Send-Command 47; $null = Wait-Menu 2000; $ok = Menu-Pick $pattern; Start-Sleep -Milliseconds 500; $ok }
function Get-ListView { [int][W]::SendMessage((Get-List $script:main), 0x108F, [IntPtr]::Zero, [IntPtr]::Zero) }

Run-Check 'folder-view-memory' {
  # Folder A's shown columns (Date modified hidden), sort (Type, descending), grouping (by Type), column order and
  # widths come back after going to folder B and back and after a restart, and B keeps its own; then each view mode
  # comes back the same two ways, as the list shows it and as folders.txt names it.
  $a = New-ViewDir 'filebox-smoke-fva'; $b = New-ViewDir 'filebox-smoke-fvb'
  try {
    if (-not (Launch-Fresh $a)) { return @('FAIL', 'no main window') }
    if (-not (Wait-Until { (Get-Count $script:main) -eq 6 } 5000)) { return @('FAIL', "count=$(Get-Count $script:main)") }
    $list = Get-List $script:main; $hdr = [W]::FindWindowEx($list, [IntPtr]::Zero, 'SysHeader32', $null)
    $fresh = Get-ViewState $list
    $type = Col-Title $a 2
    Right-Click-Header $list $hdr 1; $null = Wait-Menu 2000; $hid = Menu-Pick (Col-Title $a 3); Start-Sleep -Milliseconds 600
    $picked = (Sort-Pick $type) -and (Sort-Pick 'Descending') -and (Sort-Pick "Group by $type")
    $hdr = [W]::FindWindowEx($list, [IntPtr]::Zero, 'SysHeader32', $null)
    $null = [W]::SendMessage($list, 0x101E, [IntPtr]1, [IntPtr]222)
    $o = $null; $null = [P]::Call($list, 0x103A, 3, @(0, 2, 1), [ref]$o)
    # Size column to fit, on Size, makes the app read the whole header, as the end of a drag does.
    Right-Click-Header $list $hdr 2; $null = Wait-Menu 2000; $null = Menu-Pick 'Size column to fit'; Start-Sleep -Milliseconds 800
    $want = Get-ViewState $list
    $null = Go-Folder $b 6; Start-Sleep -Milliseconds 300; $other = Get-ViewState $list
    $null = Go-Folder $a 6; Start-Sleep -Milliseconds 300; $back = Get-ViewState $list; $rows = (Get-RowNames $list) -join ','
    Close-App
    # Type is shell column 2: sorted by it, descending, grouped by it.
    $line = Get-FolderLine $a; $sorted = $line -match "^details`t2`t1`t2`t"
    if (-not (Relaunch $a)) { return @('FAIL', 'no main window after the restart') }
    $null = Wait-Until { (Get-Count $script:main) -eq 6 } 5000; Start-Sleep -Milliseconds 300
    $list = Get-List $script:main; $restart = Get-ViewState $list; $rows2 = (Get-RowNames $list) -join ','
    $views = @((60, 'extra-large'), (26, 'icons'), (61, 'medium'), (62, 'small'), (65, 'list'), (66, 'tiles'), (67, 'content'), (25, 'details'))
    $vok = $true; $vout = @()
    foreach ($v in $views) {
      $null = Send-Command $v[0]; Start-Sleep -Milliseconds 500
      $v0 = Get-ViewState (Get-List $script:main)
      $null = Go-Folder $b 6; $null = Go-Folder $a 6; Start-Sleep -Milliseconds 300
      $v1 = Get-ViewState (Get-List $script:main)
      Close-App; $null = Relaunch $a; $null = Wait-Until { (Get-Count $script:main) -eq 6 } 5000; Start-Sleep -Milliseconds 300
      $v2 = Get-ViewState (Get-List $script:main)
      $named = ((Get-FolderLine $a) -split "`t")[0]
      $same = (Same-State $v0 $v1) -and (Same-State $v1 $v2)
      $vout += "$($v[1]) $(if ($same) { 'kept' } else { "'$v0' -> '$v1' -> '$v2'" }) file=$named"
      $vok = $vok -and $same -and $named -eq $v[1]
    }
    $d = "hid=$hid sort/group picked=$picked; line '$line'; fresh '$fresh'; set '$want'; B '$other'; back '$back' rows $rows; restart '$restart' rows $rows2; views: $($vout -join ', ')"
    if ($hid -and $picked -and $sorted -and $rows -eq $rows2 -and -not (Same-State $want $fresh) -and (Same-State $back $want) -and (Same-State $restart $want) -and -not (Same-State $other $want) -and $vok) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh; Remove-Item $a, $b -Recurse -Force -ErrorAction SilentlyContinue }
}

Run-Check 'folder-view-tab-switch' {
  # A column width changed in folder A's tab, and the tab switched at once (before the app read the header), stays
  # with A: on disk under A, and on screen when A's tab comes back; B's line does not get A's width.
  $a = New-ViewDir 'filebox-smoke-fta'; $b = New-ViewDir 'filebox-smoke-ftb'
  try {
    if (-not (Launch-Fresh $a)) { return @('FAIL', 'no main window') }
    if (-not (Wait-Until { (Get-Count $script:main) -eq 6 } 5000)) { return @('FAIL', "count=$(Get-Count $script:main)") }
    $null = Send-Command 10; Start-Sleep -Milliseconds 800
    $inB = Go-Folder $b 6
    $null = Send-Command 12; $inA = Wait-Until { (Get-Title $script:main) -like 'filebox-smoke-fta*' } 3000; Start-Sleep -Milliseconds 400
    $list = Get-List $script:main; $hdr = [W]::FindWindowEx($list, [IntPtr]::Zero, 'SysHeader32', $null)
    $null = [W]::SendMessage($list, 0x101E, [IntPtr]2, [IntPtr]333)
    # The pick's Enter and the tab switch wait in one queue: the switch runs before the app reads the header.
    Right-Click-Header $list $hdr 1; $menu = Wait-Menu 2000; $entries = @([W]::MenuEntries($script:menu)) -join ' / '; $fit = Menu-Pick 'Size column to fit'; $null = Send-Command 12
    Start-Sleep -Milliseconds 3000
    $la = Get-FolderLine $a; $lb = Get-FolderLine $b
    $null = Send-Command 12; $null = Wait-Until { (Get-Title $script:main) -like 'filebox-smoke-fta*' } 3000; Start-Sleep -Milliseconds 400
    $shown = Col-Width (Get-List $script:main) 2
    $d = "menu '$entries' fit=$fit; B tab=$inB, back to A=$inA; A line '$la'; B line '$lb'; A's column 2 on return=$shown"
    # The file keeps 96-DPI pixels: A's columns are written, and B's line (if any) is not A's columns.
    $cols = { param($l) ($l -split "`t")[4] }
    if ($inB -and $inA -and $la -and (-not $lb -or (& $cols $lb) -ne (& $cols $la)) -and [Math]::Abs($shown - 333) -le 1) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh; Remove-Item $a, $b -Recurse -Force -ErrorAction SilentlyContinue }
}

# Ctrl+N from window $p1 ($m1): the second process, its window in $script:main and the process in $script:cur.
function Open-Second($p1) {
  $name = [IO.Path]::GetFileNameWithoutExtension($Exe); $path = (Resolve-Path $Exe).Path
  $null = Send-Command 59
  $script:second = $null
  $null = Wait-Until { $script:second = @(Get-Process -Name $name -ErrorAction SilentlyContinue | Where-Object { $_.Id -ne $p1.Id -and $_.Path -eq $path })[0]; $null -ne $script:second } 5000
  if (-not $script:second) { return $false }
  $null = $script:second.Handle
  $script:cur = $script:second; $script:main = Get-Main $script:second
  $script:main -ne [IntPtr]::Zero
}

Run-Check 'folder-view-two-windows' {
  # Two windows on one profile: window 1 sets A to Tiles, a second window (Ctrl+N) sets B to List and closes, then
  # window 1 sets A to Content and closes last. folders.txt keeps both folders: the second window's is not lost,
  # and window 1 did not write over it.
  $a = New-ViewDir 'filebox-smoke-fwa'; $b = New-ViewDir 'filebox-smoke-fwb'
  $script:second = $null
  try {
    if (-not (Launch-Fresh $a)) { return @('FAIL', 'no main window') }
    if (-not (Wait-Until { (Get-Count $script:main) -eq 6 } 5000)) { return @('FAIL', "count=$(Get-Count $script:main)") }
    $first = $script:cur; $m1 = $script:main
    $null = Send-Command 66; Start-Sleep -Milliseconds 2500
    $l1 = Get-FolderLine $a
    if (-not (Open-Second $first)) { return @('FAIL', "no second window; A line after Tiles '$l1'") }
    $second = $script:second
    $null = Wait-Until { (Get-Count $script:main) -eq 6 } 5000
    $inB = Go-Folder $b 6
    $null = Send-Command 65; Start-Sleep -Milliseconds 500
    Close-App $second $script:main
    $l2 = Get-FolderLine $b
    $script:cur = $first; $script:main = $m1
    $null = Send-Command 67; Start-Sleep -Milliseconds 500
    Close-App $first $m1
    $la = ((Get-FolderLine $a) -split "`t")[0]; $lb = ((Get-FolderLine $b) -split "`t")[0]
    $d = "window 1 A tiles line '$l1'; window 2 in B=$inB, B line after it closed '$l2'; after window 1 closed: A=$la B=$lb"
    if ($inB -and $la -eq 'content' -and $lb -eq 'list') { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Stop-App $script:second; Remove-Fresh; Remove-Item $a, $b -Recurse -Force -ErrorAction SilentlyContinue }
}

Run-Check 'folder-view-two-windows-reverse' {
  # The other order: a second window opens, window 1 then sets A to List and closes, and the second window sets B to
  # Tiles and closes last. A keeps window 1's List.
  $a = New-ViewDir 'filebox-smoke-fra'; $b = New-ViewDir 'filebox-smoke-frb'
  $script:second = $null
  try {
    if (-not (Launch-Fresh $a)) { return @('FAIL', 'no main window') }
    if (-not (Wait-Until { (Get-Count $script:main) -eq 6 } 5000)) { return @('FAIL', "count=$(Get-Count $script:main)") }
    $first = $script:cur; $m1 = $script:main
    if (-not (Open-Second $first)) { return @('FAIL', 'no second window') }
    $second = $script:second; $m2 = $script:main
    $null = Wait-Until { (Get-Count $m2) -eq 6 } 5000
    $script:cur = $first; $script:main = $m1
    $null = Send-Command 65; Start-Sleep -Milliseconds 500
    Close-App $first $m1
    $l1 = ((Get-FolderLine $a) -split "`t")[0]
    $script:cur = $second; $script:main = $m2
    $inB = Go-Folder $b 6
    $null = Send-Command 66; Start-Sleep -Milliseconds 500
    Close-App $second $m2
    $la = ((Get-FolderLine $a) -split "`t")[0]; $lb = ((Get-FolderLine $b) -split "`t")[0]
    $d = "A after window 1 closed=$l1; window 2 in B=$inB; after window 2 closed: A=$la B=$lb"
    if ($inB -and $l1 -eq 'list' -and $la -eq 'list' -and $lb -eq 'tiles') { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Stop-App $script:second; Remove-Fresh; Remove-Item $a, $b -Recurse -Force -ErrorAction SilentlyContinue }
}

Run-Check 'folder-view-reset' {
  # Folder options > Reset Folders, Yes, while a second window is open: A (remembered as Details without Date
  # modified, Size before Type, sorted and grouped by Type) shows its default columns again (four, or more where the
  # machine's default has more: a hosted runner's adds Attributes), ungrouped, folders.txt
  # keeps no folder, and the second window, closing after it with A and B still in its memory and B changed to List,
  # writes back only B.
  $a = New-ViewDir 'filebox-smoke-fza'; $b = New-ViewDir 'filebox-smoke-fzb'
  $script:second = $null
  try {
    $script:fake = Join-Path $env:TEMP "filebox-smoke-appdata-$PID"
    New-Profile $script:fake
    $long = { param($d) (New-Object -ComObject Shell.Application).NameSpace($d).Self.Path }
    [IO.File]::WriteAllText((Join-Path $script:fake 'filebox\folders.txt'), "format=1`ndetails`t2`t1`t2`t0:280,1:150,2:120`t$(& $long $a)`ncontent`t0`t0`t-`t`t$(& $long $b)`n")
    if (-not (Relaunch $a)) { return @('FAIL', 'no main window') }
    if (-not (Wait-Until { (Get-Count $script:main) -eq 6 } 5000)) { return @('FAIL', "count=$(Get-Count $script:main)") }
    $first = $script:cur; $m1 = $script:main
    $cols = { [int][W]::SendMessage([W]::FindWindowEx((Get-List $script:main), [IntPtr]::Zero, 'SysHeader32', $null), 0x1200, [IntPtr]::Zero, [IntPtr]::Zero) }
    $groups = { [int][W]::SendMessage((Get-List $script:main), 0x10AF, [IntPtr]::Zero, [IntPtr]::Zero) }
    $set = "columns=$(& $cols) groups=$(& $groups)"
    if (-not (Open-Second $first)) { return @('FAIL', 'no second window') }
    $second = $script:second; $m2 = $script:main
    $null = Wait-Until { (Get-Count $m2) -eq 6 } 5000
    $script:cur = $first; $script:main = $m1
    $null = Send-Command 91  # CMD_VIEW_SETTINGS
    $script:dlg = [IntPtr]::Zero
    $null = Wait-Until { $script:dlg = [W]::VisibleOfProcess([uint32]$first.Id, 'FileboxFolderOptions'); $script:dlg -ne [IntPtr]::Zero } 5000
    if ($script:dlg -eq [IntPtr]::Zero) { return @('FAIL', 'Folder options did not open') }
    $resetButton = [W]::GetDlgItem($script:dlg, 135)  # ID_RESET_FOLDERS
    if ($resetButton -eq [IntPtr]::Zero -or -not [W]::IsWindowVisible($resetButton) -or -not [W]::IsWindowEnabled($resetButton)) { return @('FAIL', 'Views Reset Folders button missing, hidden or disabled') }
    $null = [W]::PostMessage($resetButton, 0xF5, [IntPtr]::Zero, [IntPtr]::Zero)  # BM_CLICK
    $script:box = [IntPtr]::Zero
    $null = Wait-Until { $script:box = [W]::VisibleOfProcess([uint32]$first.Id, '#32770'); $script:box -ne [IntPtr]::Zero } 5000
    $asked = $script:box -ne [IntPtr]::Zero
    $null = [W]::PostMessage($script:box, 0x111, [IntPtr]6, [IntPtr]::Zero)  # IDYES
    $null = Wait-Until { [W]::VisibleOfProcess([uint32]$first.Id, '#32770') -eq [IntPtr]::Zero } 3000
    $null = [W]::PostMessage($script:dlg, 0x111, [IntPtr]2, [IntPtr]::Zero)  # IDCANCEL
    $default = Wait-Until { (& $cols) -ge 4 -and (& $groups) -eq 0 -and (Get-ListView) -eq 1 } 5000
    $reset = "columns=$(& $cols) groups=$(& $groups)"
    Start-Sleep -Milliseconds 2500
    $after = @([IO.File]::ReadAllLines((Join-Path $script:fake 'filebox\folders.txt')) | Where-Object { $_ -notlike 'format=*' }).Count
    $script:cur = $second; $script:main = $m2
    $inB = Go-Folder $b 6
    $null = Send-Command 65; Start-Sleep -Milliseconds 500
    Close-App $second $m2
    $la = Get-FolderLine $a; $lb = ((Get-FolderLine $b) -split "`t")[0]
    $script:cur = $first; $script:main = $m1
    $d = "A opened with $set; asked=$asked; after Yes $reset (default=$default); folders left=$after; window 2 in B=$inB; after it closed: A line '$la', B=$lb"
    if ($set -eq 'columns=3 groups=1' -and $asked -and $default -and $after -eq 0 -and $inB -and -not $la -and $lb -eq 'list') { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Stop-App $script:second; Remove-Fresh; Remove-Item $a, $b -Recurse -Force -ErrorAction SilentlyContinue }
}

Add-Type @'
using System; using System.Runtime.InteropServices; using System.Text;
public static class Tree {
  delegate bool EnumProc(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] static extern bool EnumChildWindows(IntPtr h, EnumProc f, IntPtr l);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern int GetClassName(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] static extern IntPtr SendMessage(IntPtr h, uint m, IntPtr w, IntPtr l);
  [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("kernel32.dll")] static extern IntPtr OpenProcess(uint access, bool inherit, uint pid);
  [DllImport("kernel32.dll")] static extern IntPtr VirtualAllocEx(IntPtr p, IntPtr a, UIntPtr size, uint type, uint protect);
  [DllImport("kernel32.dll")] static extern bool VirtualFreeEx(IntPtr p, IntPtr a, UIntPtr size, uint type);
  [DllImport("kernel32.dll")] static extern bool WriteProcessMemory(IntPtr p, IntPtr a, byte[] buf, UIntPtr n, out UIntPtr done);
  [DllImport("kernel32.dll")] static extern bool ReadProcessMemory(IntPtr p, IntPtr a, byte[] buf, UIntPtr n, out UIntPtr done);
  [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr h);
  // The first window of class `cls` anywhere under `parent`.
  public static IntPtr Find(IntPtr parent, string cls) {
    IntPtr found = IntPtr.Zero;
    EnumChildWindows(parent, (h, l) => { var sb = new StringBuilder(64); GetClassName(h, sb, 64); if (sb.ToString() == cls) { found = h; return false; } return true; }, IntPtr.Zero);
    return found;
  }
  // The selected item's text of tree view `tree`: TVM_GETNEXTITEM (TVGN_CARET), then TVM_GETITEMW with a TVITEMW in
  // the tree's own process (x64: mask, hItem at 8, pszText at 24, cchTextMax at 32).
  public static string Selection(IntPtr tree) {
    IntPtr item = SendMessage(tree, 0x110A, (IntPtr)9, IntPtr.Zero);
    if (item == IntPtr.Zero) return "";
    uint pid; GetWindowThreadProcessId(tree, out pid);
    IntPtr p = OpenProcess(0x0008 | 0x0010 | 0x0020, false, pid);
    IntPtr mem = VirtualAllocEx(p, IntPtr.Zero, (UIntPtr)(56 + 1040), 0x3000, 0x04);
    var b = new byte[56 + 1040]; UIntPtr n;
    BitConverter.GetBytes(1).CopyTo(b, 0);
    BitConverter.GetBytes((long)item).CopyTo(b, 8);
    BitConverter.GetBytes((long)mem + 56).CopyTo(b, 24);
    BitConverter.GetBytes(520).CopyTo(b, 32);
    WriteProcessMemory(p, mem, b, (UIntPtr)b.Length, out n);
    SendMessage(tree, 0x113E, IntPtr.Zero, mem);
    ReadProcessMemory(p, mem, b, (UIntPtr)b.Length, out n);
    VirtualFreeEx(p, mem, UIntPtr.Zero, 0x8000); CloseHandle(p);
    string s = Encoding.Unicode.GetString(b, 56, 1040); int z = s.IndexOf('\0');
    return z < 0 ? s : s.Substring(0, z);
  }
}
'@

Run-Check 'archive-extract-folder' {
  # Extract all to... opens its folder dialog on the archive's own folder, as Explorer's Extract all offers it.
  $dir = Join-Path $env:TEMP "filebox-smoke-rarx-$PID"
  New-Item -ItemType Directory -Path $dir -Force | Out-Null
  $rar = Join-Path $dir 'smoke.rar'
  [IO.File]::WriteAllBytes($rar, [W]::Rar5())
  try {
    if (-not (Launch-Fresh $rar)) { return @('FAIL', 'no main window within 5 s') }
    if (-not (Wait-Until { (Get-Count $script:main) -eq 1 } 4000)) { return @('FAIL', "count=$(Get-Count $script:main)") }
    $list = Get-List $script:main
    $null = [W]::PostMessage($list, 0x7B, [IntPtr]0, [IntPtr](-1))
    if ((Wait-Menu 3000) -eq [IntPtr]::Zero) { return @('FAIL', 'no archive menu') }
    if (-not (Menu-Pick 'Extract all to*')) { return @('FAIL', "no Extract all to... in '$(@([W]::MenuEntries($script:menu)) -join ' / ')'") }
    $script:dlg = [IntPtr]::Zero
    $null = Wait-Until { $script:dlg = [W]::VisibleOfProcess([uint32]$script:cur.Id, '#32770'); $script:dlg -ne [IntPtr]::Zero } 5000
    if ($script:dlg -eq [IntPtr]::Zero) { return @('FAIL', 'no folder dialog') }
    $tree = [Tree]::Find($script:dlg, 'SysTreeView32')
    $want = Split-Path $dir -Leaf
    $script:sel = ''
    $at = Wait-Until { $script:sel = [Tree]::Selection($tree); $script:sel -eq $want } 3000
    $null = [W]::PostMessage($script:dlg, 0x111, [IntPtr]2, [IntPtr]::Zero)  # IDCANCEL
    $d = "dialog '$(Get-Title $script:dlg)' selects '$($script:sel)', want '$want'"
    if ($at) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh; Remove-Item $dir -Recurse -Force -ErrorAction SilentlyContinue }
}

# Pixels of the "always keep on this device" mark's green (107C10) in `r` (window coordinates) of `bmp`.
function Count-Green($bmp, $r) {
  $n = 0
  for ($y = [Math]::Max(0, $r.T); $y -lt [Math]::Min($bmp.Height, $r.B); $y++) {
    for ($x = [Math]::Max(0, $r.L); $x -lt [Math]::Min($bmp.Width, $r.R); $x++) {
      $c = $bmp.GetPixel($x, $y); if ($c.G - [Math]::Max($c.R, $c.B) -gt 50) { $n++ }
    }
  }
  $n
}

Run-Check 'cloud-marks' {
  # A file kept "always on this device" (FILE_ATTRIBUTE_PINNED, attrib +P) shows the green check on its icon in Details,
  # Large icons and Tiles; the plain file beside it shows none.
  $dir = Join-Path $env:TEMP "filebox-smoke-cloud-$PID"
  New-Item -ItemType Directory -Path $dir -Force | Out-Null
  foreach ($n in 'kept.fbsmk', 'plain.fbsmk') { Set-Content -Path (Join-Path $dir $n) -Value 'x' }
  attrib +P (Join-Path $dir 'kept.fbsmk')
  $pinned = ([IO.File]::GetAttributes((Join-Path $dir 'kept.fbsmk')) -band 0x80000) -ne 0
  $out = @(); $ok = $pinned
  try {
    foreach ($view in 'details', 'icons', 'tiles') {
      $script:fake = Join-Path $env:TEMP "filebox-smoke-appdata-$PID"
      New-Profile $script:fake
      [IO.File]::WriteAllText((Join-Path $script:fake 'filebox\folders.txt'), "format=1`n$view`t0`t0`t-`t`t$dir`n")
      $appdata = $env:APPDATA
      try { $env:APPDATA = $script:fake; $null = Launch $dir } finally { $env:APPDATA = $appdata }
      if (-not (Wait-Until { (Get-Count $script:main) -eq 2 } 5000)) { $out += "${view}: count=$(Get-Count $script:main)"; $ok = $false; Remove-Fresh; continue }
      $list = Get-List $script:main; $at = Get-RelativeRect $list $script:main
      $script:g = @{}
      $measure = {
        $bmp = Get-WindowBitmap $script:main
        for ($i = 0; $i -lt 2; $i++) {
          $r = Get-Rect $list 0x100E $i 1  # LVIR_ICON
          $script:g[[W]::ItemText($list, $i)] = Count-Green $bmp @{ L = $at.L + $r.L; T = $at.T + $r.T; R = $at.L + $r.R; B = $at.T + $r.B }
        }
        $bmp.Dispose()
        $script:g['kept.fbsmk'] - $script:g['plain.fbsmk'] -ge 20
      }
      $null = Wait-Until $measure 4000
      $out += "${view}: kept=$($script:g['kept.fbsmk']) plain=$($script:g['plain.fbsmk'])"
      $ok = $ok -and $script:g['kept.fbsmk'] - $script:g['plain.fbsmk'] -ge 20
      Remove-Fresh
    }
    $d = "attrib +P took=$pinned; green pixels on the icon, " + ($out -join '; ')
    if ($ok) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh; Remove-Item $dir -Recurse -Force -ErrorAction SilentlyContinue }
}

Run-Check 'folder-options-expand' {
  # Settings > Views: the native Expand to open folder checkbox (ID 142).
  # Verify the actual before/after check state, then commit the opposite value.
  try {
    if (-not (Launch-Fresh 'C:\Windows')) { return @('FAIL', 'no main window within 5 s') }
    $null = Send-Command 91  # CMD_VIEW_SETTINGS
    $script:dlg = [IntPtr]::Zero
    $null = Wait-Until { $script:dlg = [W]::VisibleOfProcess([uint32]$script:cur.Id, 'FileboxFolderOptions'); $script:dlg -ne [IntPtr]::Zero } 5000
    if ($script:dlg -eq [IntPtr]::Zero) { return @('FAIL', 'Settings did not open') }
    $opts = [W]::GetDlgItem($script:dlg, 142)
    if ($opts -eq [IntPtr]::Zero -or -not [W]::IsWindowVisible($opts) -or -not [W]::IsWindowEnabled($opts)) { return @('FAIL', 'Views checkbox Expand to open folder missing, hidden or disabled') }
    $before = [int][W]::SendMessage($opts, 0xF0, [IntPtr]::Zero, [IntPtr]::Zero) # BM_GETCHECK
    if ($before -notin 0, 1) { return @('FAIL', "unexpected checkbox state $before") }
    $want = 1 - $before
    $null = [W]::PostMessage($opts, 0xF5, [IntPtr]::Zero, [IntPtr]::Zero) # BM_CLICK
    $toggled = Wait-Until { [int][W]::SendMessage($opts, 0xF0, [IntPtr]::Zero, [IntPtr]::Zero) -eq $want } 2000
    $null = [W]::PostMessage($script:dlg, 0x111, [IntPtr]1, [IntPtr]::Zero) # IDOK
    $closed = Wait-Until { [W]::VisibleOfProcess([uint32]$script:cur.Id, 'FileboxFolderOptions') -eq [IntPtr]::Zero } 3000
    $ini = Get-Content -Raw (Join-Path $script:fake 'filebox\settings.ini')
    $key = [regex]::Match($ini, '(?m)^expand_to_folder=(true|false)\s*$').Groups[1].Value
    $expected = if ($want -eq 1) { 'true' } else { 'false' }
    $d = "Views checkbox $before -> $want (toggled=$toggled), OK (closed=$closed) wrote '$key' (want '$expected')"
    if ($toggled -and $closed -and $key -eq $expected) { @('PASS', $d) } else { @('FAIL', "$d; settings.ini: $($ini -replace '\r?\n', ' | ')") }
  } finally { Remove-Fresh }
}

# Disk usage (More > Disk usage, CMD_DISK_USAGE 89): a scratch tree of known sizes shows one rectangle per item whose
# MSAA area matches its share within 3 %, a junction inside is not walked, Enter on a folder zooms in and Backspace
# comes back, Details (CMD_VIEW1 25) shows the same items as a list in size order, the file list's commands sent to
# the map leave the window answering, and Back returns to the folder's list.
Add-Type -ReferencedAssemblies Accessibility @'
using System; using System.Runtime.InteropServices; using System.Collections.Generic; using Accessibility;
public static class DuAcc {
  [DllImport("oleacc.dll")] static extern int AccessibleObjectFromWindow(IntPtr h, uint id, ref Guid iid, [MarshalAs(UnmanagedType.Interface)] out object o);
  [DllImport("oleacc.dll")] static extern int AccessibleChildren(IAccessible p, int start, int n, [Out] object[] kids, out int got);
  // "name|width|height" of each child of the window's own object.
  public static List<string> Items(IntPtr h) {
    var rows = new List<string>();
    Guid g = new Guid("618736E0-3C3D-11CF-810C-00AA00389B71"); object o;
    if (AccessibleObjectFromWindow(h, 0xFFFFFFFC, ref g, out o) != 0 || o == null) return rows;
    var a = (IAccessible)o;
    int n = 0; try { n = a.accChildCount; } catch {}
    var kids = new object[Math.Min(n, 3000)]; int got; AccessibleChildren(a, 0, kids.Length, kids, out got);
    for (int i = 0; i < got; i++) {
      var ka = kids[i] as IAccessible; object id = ka != null ? (object)0 : kids[i]; var owner = ka ?? a;
      int l = 0, t = 0, w = 0, hh = 0; string name = "";
      try { owner.accLocation(out l, out t, out w, out hh, id); } catch {}
      try { name = owner.get_accName(id) ?? ""; } catch {}
      rows.Add(name + "|" + w + "|" + hh);
    }
    return rows;
  }
}
'@
function Get-Usage { [W]::FindWindowEx($script:main, [IntPtr]::Zero, 'FileboxUsage', [NullString]::Value) }
function Get-UsageItems { , @([DuAcc]::Items((Get-Usage)) | ForEach-Object { $p = $_ -split '\|'; [pscustomobject]@{ Name = $p[0]; Area = [double]$p[1] * [double]$p[2] } }) }
function Test-Answers { $r = [IntPtr]::Zero; [W]::SendMessageTimeout($script:main, 0, [IntPtr]::Zero, [IntPtr]::Zero, 2, 2000, [ref]$r) -ne [IntPtr]::Zero }
Run-Check 'disk-usage' {
  $dir = Join-Path $env:TEMP "filebox-smoke-usage-$PID"
  Remove-Item $dir -Recurse -Force -ErrorAction SilentlyContinue
  New-Item -ItemType Directory -Path (Join-Path $dir 'mid') -Force | Out-Null
  $kb = 1024
  [IO.File]::WriteAllBytes((Join-Path $dir 'big.bin'), (New-Object byte[] (600 * $kb)))
  [IO.File]::WriteAllBytes((Join-Path $dir 'small.bin'), (New-Object byte[] (100 * $kb)))
  [IO.File]::WriteAllBytes((Join-Path $dir 'mid\one.bin'), (New-Object byte[] (200 * $kb)))
  [IO.File]::WriteAllBytes((Join-Path $dir 'mid\two.bin'), (New-Object byte[] (100 * $kb)))
  # Followed, this junction would count the whole tree again.
  $null = cmd /c mklink /J (Join-Path $dir 'loop') $dir
  try {
    if (-not (Launch-Fresh $dir)) { return @('FAIL', 'no main window within 5 s') }
    $null = Wait-Until { (Get-Count $script:main) -eq 4 } 5000
    $null = Send-Command 89
    $null = Wait-Until { $u = Get-Usage; $u -ne [IntPtr]::Zero -and [W]::IsWindowVisible($u) -and (Get-UsageItems).Count -eq 3 -and (Get-Status) -notmatch 'Reading' } 8000
    $items = Get-UsageItems
    $d = @("map: $(($items | ForEach-Object { $_.Name }) -join ' / ')")
    $total = ($items | Measure-Object Area -Sum).Sum
    $want = @{ 'big.bin' = 0.6; 'mid' = 0.3; 'small.bin' = 0.1 }
    $off = @(foreach ($k in $want.Keys) {
      $it = @($items | Where-Object { $_.Name -like "$k, *" })[0]
      if (-not $it -or [math]::Abs($it.Area / $total - $want[$k]) -gt 0.03) { "$k=$(if ($it) { [math]::Round($it.Area / $total, 3) } else { 'missing' })" }
    })
    $junction = @($items | Where-Object { $_.Name -like 'loop*' }).Count -eq 0 -and ((Get-Status) -match '1000[.,]0 KB|1000 KB|1[.,]0 MB')
    $d += "areas within 3 %: $(-not $off) $($off -join ' '); junction not walked (total 1000 KB): $junction; status '$(Get-Status)'"
    # Enter on mid (type-ahead 'm' focuses it): zoomed into it; Backspace: back to the top.
    $u = Get-Usage
    $null = [W]::PostMessage($u, 0x102, [IntPtr][int][char]'m', [IntPtr]::Zero)
    Start-Sleep -Milliseconds 300
    $null = [W]::PostMessage($u, 0x100, [IntPtr]0x0D, [IntPtr]::Zero)
    $zoomed = Wait-Until { $n = @((Get-UsageItems) | ForEach-Object { ($_.Name -split ',')[0] }); ($n -join ' ') -eq 'one.bin two.bin' } 3000
    $null = [W]::PostMessage($u, 0x100, [IntPtr]0x08, [IntPtr]::Zero)
    $back = Wait-Until { (Get-UsageItems).Count -eq 3 } 3000
    $d += "Enter zoomed into mid: $zoomed; Backspace came back: $back"
    # Details: the same items as a list, largest first.
    $null = Send-Command 25
    Start-Sleep -Milliseconds 400
    $rows = @((Get-UsageItems) | ForEach-Object { ($_.Name -split ',')[0] })
    $listed = ($rows -join ' ') -eq 'big.bin mid small.bin'
    $null = Send-Command 26
    $d += "list in size order: $listed ($($rows -join ' '))"
    # The file list's commands on the map: select all, invert, rename, paste, new folder, sort, view menu, fit columns.
    foreach ($c in 75, 56, 45, 44, 53, 47, 48, 70) { $null = Send-Command $c }
    Start-Sleep -Milliseconds 500
    $alive = (Test-Answers) -and (Get-UsageItems).Count -eq 3
    $d += "list commands on the map leave it answering with its 3 items: $alive"
    # Back: the folder's list again.
    $null = Send-Command 1
    $left = Wait-Until { (Get-Count $script:main) -eq 4 -and -not [W]::IsWindowVisible((Get-Usage)) } 5000
    $d += "Back returned to the folder's list: $left"
    $slow = [int64][W]::GetProp($script:main, 'filebox.slowest')
    $d += "slowest message $slow ms"
    if (-not $off -and $junction -and $zoomed -and $back -and $listed -and $alive -and $left) { @('PASS', ($d -join '; ')) } else { @('FAIL', ($d -join '; ')) }
  } finally { Remove-Fresh; $null = cmd /c rmdir (Join-Path $dir 'loop'); Remove-Item $dir -Recurse -Force -ErrorAction SilentlyContinue }
}

# ---- columns filebox works out itself (own_cols.rs) and Verify copies (verify.rs) ----
# The cells of the column titled $title, by row name, read over MSAA (the list's description: "Title: text, ...").
function Get-OwnCells($list, $title) {
  $out = @{}
  foreach ($r in [Msaa]::Rows($list)) {
    $parts = $r -split ' \| '
    if ($parts.Count -ge 2 -and $parts[1] -match ([regex]::Escape($title) + ': ([^,]*)')) { $out[$parts[0]] = $Matches[1].Trim() }
  }
  $out
}
function Sha-Hex($path) { (Get-FileHash -Algorithm SHA256 -LiteralPath $path).Hash.ToLowerInvariant() }

Run-Check 'sha256-column' {
  # Off by default; picked from the header menu its cells (read over MSAA) are the files' SHA-256 digests; new contents
  # give a new digest; the column and its place come back after a restart; the window's slowest message stays small.
  $dir = Join-Path $env:TEMP "filebox-smoke-sha-$PID"
  Remove-Item $dir -Recurse -Force -ErrorAction SilentlyContinue
  New-Item -ItemType Directory -Path $dir -Force | Out-Null
  foreach ($n in 'a', 'b', 'c') { [IO.File]::WriteAllText((Join-Path $dir "$n.txt"), "contents of $n") }
  $d = @()
  # Copy SHA-256 puts the digests on the clipboard: put back what was there.
  $clip = Save-Clipboard
  try {
    if (-not (Launch-Fresh $dir)) { return @('FAIL', 'no main window') }
    if (-not (Wait-Until { (Get-Count $script:main) -eq 3 } 5000)) { return @('FAIL', "count=$(Get-Count $script:main)") }
    $list = Get-List $script:main; $hdr = [W]::FindWindowEx($list, [IntPtr]::Zero, 'SysHeader32', $null)
    $cols0 = [int][W]::SendMessage($hdr, 0x1200, [IntPtr]::Zero, [IntPtr]::Zero)
    $off = (Get-OwnCells $list 'SHA-256').Count -eq 0
    Right-Click-Header $list $hdr 1; $null = Wait-Menu 2000; $picked = Menu-Pick 'SHA-256'
    $hdr = [W]::FindWindowEx($list, [IntPtr]::Zero, 'SysHeader32', $null)
    $want = @{}; foreach ($n in 'a', 'b', 'c') { $want[$n] = Sha-Hex (Join-Path $dir "$n.txt") }
    $match = { param($w) $c = Get-OwnCells $list 'SHA-256'; @($w.Keys | Where-Object { $k = $_; @($c.Keys | Where-Object { $_ -like "$k*" -and $c[$_] -eq $w[$k] }).Count -eq 1 }).Count -eq $w.Count }
    $shown = Wait-Until { & $match $want } 8000
    $cols1 = [int][W]::SendMessage($hdr, 0x1200, [IntPtr]::Zero, [IntPtr]::Zero)
    $d += "off by default=$off; picked=$picked; columns $cols0 -> $cols1; three digests over MSAA=$shown"
    [IO.File]::WriteAllText((Join-Path $dir 'b.txt'), 'new contents of b, longer')
    $want['b'] = Sha-Hex (Join-Path $dir 'b.txt')
    $changed = Wait-Until { & $match $want } 8000
    $d += "b.txt rewritten -> its cell follows=$changed"
    $state = Get-ViewState $list
    Close-App
    $line = Get-FolderLine $dir; $kept = $line -match "`t[^`t]*61440:[0-9]+[^`t]*`t"
    if (-not (Relaunch $dir)) { return @('FAIL', ($d + 'no main window after the restart') -join '; ') }
    $null = Wait-Until { (Get-Count $script:main) -eq 3 } 5000; Start-Sleep -Milliseconds 300
    $list = Get-List $script:main
    $again = Wait-Until { & $match $want } 8000
    $same = Same-State $state (Get-ViewState $list)
    # Copy SHA-256 on the three files: one line each, "digest  name".
    $null = Send-Command 75; Start-Sleep -Milliseconds 300
    [System.Windows.Forms.Clipboard]::Clear(); $null = Send-Command 93
    $lines = { @(([System.Windows.Forms.Clipboard]::GetText() -split "`r`n") | Where-Object { $_ }) }
    $copied = Wait-Until { $l = & $lines; $l.Count -eq 3 -and @('a', 'b', 'c' | Where-Object { $l -contains "$($want[$_])  $_.txt" }).Count -eq 3 } 5000
    # Grouped by Type, the cells still come (the list's top index means nothing with groups).
    $grouped = (Sort-Pick "Group by $(Col-Title $dir 2)") -and [int][W]::SendMessage($list, 0x10AF, [IntPtr]::Zero, [IntPtr]::Zero) -eq 1 -and (Wait-Until { & $match $want } 5000)
    $slow = [int64][W]::GetProp($script:main, 'filebox.slowest')
    $d += "folders.txt keeps it=$kept; after a restart the digests=$again, same columns and widths=$same; Copy SHA-256 -> three 'digest  name' lines=$copied; grouped, the digests=$grouped; slowest message $slow ms"
    if ($off -and $picked -and $shown -and $cols1 -eq $cols0 + 1 -and $changed -and $kept -and $again -and $same -and $copied -and $grouped) { @('PASS', ($d -join '; ')) } else { @('FAIL', ($d -join '; ')) }
  } finally { Remove-Fresh; Restore-Clipboard $clip; Remove-Item $dir -Recurse -Force -ErrorAction SilentlyContinue }
}

Run-Check 'sha256-visible-only' {
  # A folder of 10,000 files opened with the SHA-256 column on reads the rows on screen and a screen around them, never
  # the whole folder (filebox.hashed counts the files read).
  $dir = Join-Path $env:TEMP "filebox-smoke-sha-many-$PID"
  Remove-Item $dir -Recurse -Force -ErrorAction SilentlyContinue
  New-Item -ItemType Directory -Path $dir -Force | Out-Null
  for ($i = 0; $i -lt 10000; $i++) { [IO.File]::WriteAllText((Join-Path $dir ('f{0:D5}.txt' -f $i)), "$i") }
  try {
    $script:fake = Join-Path $env:TEMP "filebox-smoke-appdata-$PID"
    New-Profile $script:fake
    [IO.File]::WriteAllText((Join-Path $script:fake 'filebox\folders.txt'), "format=1`ndetails`t0`t0`t-`t0:280,61440:480`t$dir`n")
    $appdata = $env:APPDATA
    try { $env:APPDATA = $script:fake; $up = Launch $dir } finally { $env:APPDATA = $appdata }
    if (-not $up) { return @('FAIL', 'no main window') }
    if (-not (Wait-Until { (Get-Count $script:main) -eq 10000 } 30000)) { return @('FAIL', "count=$(Get-Count $script:main)") }
    $list = Get-List $script:main
    $per = [int][W]::SendMessage($list, 0x1028, [IntPtr]::Zero, [IntPtr]::Zero)
    $hashed = { [int64][W]::GetProp($script:main, 'filebox.hashed') }
    $null = Wait-Until { (& $hashed) -ge $per } 15000
    Start-Sleep -Seconds 3
    $n = & $hashed
    # End: the last screen and the one before it are read too, still nowhere near the whole folder.
    $null = [W]::PostMessage($list, 0x100, [IntPtr]0x23, [IntPtr]::Zero)
    $null = Wait-Until { (& $hashed) -ge $n + $per } 15000
    Start-Sleep -Seconds 3
    $m = & $hashed
    $d = "rows per page $per; files read at the top $n; after End $m (of 10000)"
    if ($per -gt 0 -and $n -ge $per -and $n -le 3 * ($per + 1) -and $m -gt $n -and $m -le $n + 3 * ($per + 1)) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh; Remove-Item $dir -Recurse -Force -ErrorAction SilentlyContinue }
}

# Tags and note (CMD_TAGS 115, CMD_REMOVE_TAGS 116): the dialog's two fields (WM_SETTEXT into controls 401 and 402,
# then IDOK) put two tags and a two-line note on a.txt; tags.txt in the scratch profile holds them, the Tags and Note
# columns (picked from the header menu) show them over MSAA, Ctrl+Z takes them off and Ctrl+Y puts them back; after a
# restart they are still there; a rename through filebox's own F2 keeps them under the new name; `tag:work` in the
# search box lists exactly that file; Remove tags and note on it empties both cells. A member of a .zip and a drive in
# This PC get no dialog. Every control of the dialog has a name for a screen reader.
function Open-Tags {
  $null = Send-Command 115
  $script:dlg = [IntPtr]::Zero
  $null = Wait-Until { $script:dlg = [W]::VisibleOfProcess([uint32]$script:cur.Id, 'FileboxTagsNote'); $script:dlg -ne [IntPtr]::Zero } 3000
  $script:dlg
}
function Save-Tags($tags, $note) {
  $null = [W]::SendText([W]::GetDlgItem($script:dlg, 401), 0x0C, [IntPtr]::Zero, $tags)
  if ($null -ne $note) { $null = [W]::SendText([W]::GetDlgItem($script:dlg, 402), 0x0C, [IntPtr]::Zero, $note) }
  Start-Sleep -Milliseconds 200
  $null = [W]::PostMessage($script:dlg, 0x111, [IntPtr]1, [IntPtr]::Zero)
  Wait-Until { [W]::VisibleOfProcess([uint32]$script:cur.Id, 'FileboxTagsNote') -eq [IntPtr]::Zero } 3000
}
function Get-TagsFile { $f = Join-Path $script:fake 'filebox\tags.txt'; if (Test-Path $f) { , @([IO.File]::ReadAllLines($f)) } else { , @() } }
Run-Check 'tags-note' {
  $dir = Join-Path $env:TEMP "filebox-smoke-tags-$PID"
  Remove-Item $dir -Recurse -Force -ErrorAction SilentlyContinue
  New-Item -ItemType Directory -Path $dir -Force | Out-Null
  foreach ($n in 'a', 'b', 'c') { [IO.File]::WriteAllText((Join-Path $dir "$n.txt"), $n) }
  $d = @()
  try {
    if (-not (Launch-Fresh $dir)) { return @('FAIL', 'no main window') }
    $list = Get-List $script:main
    if (-not (Wait-Until { (Get-Count $script:main) -eq 3 } 5000)) { return @('FAIL', "count=$(Get-Count $script:main)") }
    Select-Rows $list @('a.txt') 'a.txt'
    if ((Open-Tags) -eq [IntPtr]::Zero) { return @('FAIL', 'Tags and note opened no dialog with a.txt selected') }
    $unnamed = @(Get-Unnamed $script:dlg)
    $closed = Save-Tags 'work, two words' "line 1`r`nline 2"
    # Written just after the dialog goes.
    $stored = Wait-Until { $script:lines = Get-TagsFile; $line = @($script:lines | Where-Object { $_ -like "*\$(Split-Path $dir -Leaf)\a.txt" })[0]; $script:lines.Count -eq 2 -and $script:lines[0] -eq 'format=1' -and $line -match "^\d+`twork,two words`tline 1\\nline 2`t" } 3000
    $lines = $script:lines
    $d += "dialog closed on Save=$closed; tags.txt [$($lines -join ' / ')] holds them=$stored; unnamed: $($unnamed -join '; ')"
    # The two columns, off by default, picked from the header menu.
    $hdr = [W]::FindWindowEx($list, [IntPtr]::Zero, 'SysHeader32', $null)
    $off = -not (@([Msaa]::Rows($list)) -match 'Tags \(Filebox\): ')
    Right-Click-Header $list $hdr 1; $null = Wait-Menu 2000; $p1 = Menu-Pick 'Tags (filebox)'
    Start-Sleep -Milliseconds 300
    $hdr = [W]::FindWindowEx($list, [IntPtr]::Zero, 'SysHeader32', $null)
    Right-Click-Header $list $hdr 1; $null = Wait-Menu 2000; $p2 = Menu-Pick 'Note'
    # A row's accessible text is "name | Column: value; Column: value | ...": Tags (comma-separated) comes before Note,
    # an empty cell is left out, and the mark between columns is the user's list separator (';' or ',').
    $cells = { param($name, $tags, $note)
      $r = @([Msaa]::Rows($list) | Where-Object { $_ -like "$name |*" })[0]
      if (-not $r) { return $false }
      $t = if ($tags) { $r -match ('Tags \(Filebox\): ' + [regex]::Escape($tags) + '([;,] | \|)') } else { $r -notmatch 'Tags \(Filebox\): ' }
      $n = if ($note) { $r -match ('Note: ' + [regex]::Escape($note) + '([;,] | \||$)') } else { $r -notmatch 'Note: ' }
      $t -and $n }
    $shown = Wait-Until { & $cells 'a.txt' 'work, two words' 'line 1' } 5000
    $others = @([Msaa]::Rows($list) | Where-Object { $_ -match 'Tags \(Filebox\): \S' }).Count
    $d += "columns off by default=$off, picked=$p1,$p2; a.txt cells over MSAA=$shown ($(@([Msaa]::Rows($list)) -match '^a\.txt' -join ' / ')); tagged cells=$others"
    # Undo and Redo.
    $null = Send-Command 63
    $undone = (Wait-Until { & $cells 'a.txt' '' '' } 3000) -and (Get-TagsFile).Count -eq 1
    $null = Send-Command 64
    $redone = (Wait-Until { & $cells 'a.txt' 'work, two words' 'line 1' } 3000) -and (Get-TagsFile).Count -eq 2
    $d += "Ctrl+Z -> gone=$undone; Ctrl+Y -> back=$redone"
    Close-App
    if (-not (Relaunch $dir)) { return @('FAIL', ($d + 'no main window after the restart') -join '; ') }
    $null = Wait-Until { (Get-Count $script:main) -eq 3 } 5000
    $list = Get-List $script:main
    $kept = Wait-Until { & $cells 'a.txt' 'work, two words' 'line 1' } 5000
    # filebox's own rename (F2): the entry follows.
    Select-Rows $list @('a.txt') 'a.txt'
    $null = Rename-Focused $list 'renamed.txt' 0x0D
    $moved = Wait-Until { (Get-RowNames $list) -contains 'renamed.txt' -and (& $cells 'renamed.txt' 'work, two words' 'line 1') } 5000
    $follows = Wait-Until { $file = Get-TagsFile; @($file | Where-Object { $_ -like "*\$(Split-Path $dir -Leaf)\renamed.txt" }).Count -eq 1 -and @($file | Where-Object { $_ -like "*\a.txt" }).Count -eq 0 } 3000
    $d += "after a restart=$kept; F2 to renamed.txt -> cells follow=$moved, tags.txt follows=$follows"
    # tag:work in the search box: that file only.
    $box = [W]::VisibleEdit($script:main)
    $null = [W]::SendText($box, 0x0C, [IntPtr]::Zero, 'tag:work')
    $null = [W]::PostMessage($box, 0x100, [IntPtr]0x0D, [IntPtr]::Zero)
    $found = Wait-Until { (Get-Title $script:main).StartsWith('Search') -and (Get-Count $script:main) -eq 1 -and (Get-RowNames $list)[0] -eq 'renamed.txt' } 8000
    Start-Sleep -Milliseconds 1500
    $rows = (Get-RowNames $list) -join ','
    $d += "tag:work -> [$rows] exactly renamed.txt=$($found -and $rows -eq 'renamed.txt')"
    # Remove tags and note, back in the folder.
    $null = Send-Command 1; $null = Wait-Until { (Get-Count $script:main) -eq 3 } 5000
    Select-Rows $list @('renamed.txt') 'renamed.txt'
    $null = Send-Command 116
    $removed = (Wait-Until { & $cells 'renamed.txt' '' '' } 3000) -and (Wait-Until { (Get-TagsFile).Count -eq 1 } 3000)
    $d += "Remove tags and note -> empty=$removed"
    # Not offered where the items are not files of a folder: a member of a .zip opened as a folder, a drive in This PC.
    $zip = Join-Path $env:TEMP "filebox-smoke-tagszip-$PID.zip"
    Compress-Archive -LiteralPath (Join-Path $dir 'b.txt') -DestinationPath $zip -Force
    $none = @()
    foreach ($place in @($zip, 'shell:MyComputerFolder')) {
      Go-Address $place
      $null = Wait-Until { (Get-Count $script:main) -ge 1 -and (Get-Title $script:main) -notlike 'filebox-smoke-tags-*' } 5000
      Start-Sleep -Milliseconds 800
      $first = @(Get-RowNames $list)[0]
      Select-Rows $list @($first) $first
      $null = Send-Command 115
      Start-Sleep -Milliseconds 1200
      $opened = [W]::VisibleOfProcess([uint32]$script:cur.Id, 'FileboxTagsNote') -ne [IntPtr]::Zero
      if ($opened) { $null = [W]::PostMessage([W]::VisibleOfProcess([uint32]$script:cur.Id, 'FileboxTagsNote'), 0x10, [IntPtr]::Zero, [IntPtr]::Zero) }
      $none += "$(Split-Path $place -Leaf) '$first' opened=$opened"
    }
    Remove-Item $zip -Force -ErrorAction SilentlyContinue
    $refused = @($none | Where-Object { $_ -like '*opened=True' }).Count -eq 0
    $d += "not offered: $($none -join ', ')"
    if ($closed -and $stored -and $unnamed.Count -eq 0 -and $off -and $p1 -and $p2 -and $shown -and $others -eq 1 -and $undone -and $redone -and $kept -and $moved -and $follows -and $found -and $rows -eq 'renamed.txt' -and $removed -and $refused) { @('PASS', ($d -join '; ')) } else { @('FAIL', ($d -join '; ')) }
  } finally { Remove-Fresh; Remove-Item $dir -Recurse -Force -ErrorAction SilentlyContinue }
}

Run-Check 'tags-note-two-windows' {
  # Two windows on one profile: window 1 tags a.txt, a second window (Ctrl+N) tags b.txt and closes, then window 1,
  # which has not read the file since, tags c.txt. tags.txt keeps all three: neither window wrote over the other.
  $dir = Join-Path $env:TEMP "filebox-smoke-tags2-$PID"
  Remove-Item $dir -Recurse -Force -ErrorAction SilentlyContinue
  New-Item -ItemType Directory -Path $dir -Force | Out-Null
  foreach ($n in 'a', 'b', 'c') { [IO.File]::WriteAllText((Join-Path $dir "$n.txt"), $n) }
  $script:second = $null
  try {
    if (-not (Launch-Fresh $dir)) { return @('FAIL', 'no main window') }
    if (-not (Wait-Until { (Get-Count $script:main) -eq 3 } 5000)) { return @('FAIL', "count=$(Get-Count $script:main)") }
    $first = $script:cur; $m1 = $script:main
    Select-Rows (Get-List $m1) @('a.txt') 'a.txt'
    $a = (Open-Tags) -ne [IntPtr]::Zero -and (Save-Tags 'from-a' $null)
    if (-not (Open-Second $first)) { return @('FAIL', 'no second window') }
    $second = $script:second
    $null = Wait-Until { (Get-Count $script:main) -eq 3 } 5000
    Select-Rows (Get-List $script:main) @('b.txt') 'b.txt'
    $b = (Open-Tags) -ne [IntPtr]::Zero -and (Save-Tags 'from-b' $null)
    Close-App $second $script:main
    $script:cur = $first; $script:main = $m1
    Select-Rows (Get-List $m1) @('c.txt') 'c.txt'
    $c = (Open-Tags) -ne [IntPtr]::Zero
    $sel = @(Get-SelectedRows (Get-List $m1)).Count
    $c = $c -and (Save-Tags 'from-a-again' $null)
    $has = { param($tag, $name) @($script:lines | Where-Object { $_ -match "^\d+`t$tag`t`t" -and $_ -like "*\$(Split-Path $dir -Leaf)\$name" }).Count -eq 1 }
    # Written just after the dialog goes.
    $all = Wait-Until { $script:lines = Get-TagsFile; (& $has 'from-a' 'a.txt') -and (& $has 'from-b' 'b.txt') -and (& $has 'from-a-again' 'c.txt') } 3000
    $lines = $script:lines
    $d = "saved in window 1=$a, window 2=$b, window 1 again=$c (rows selected $sel); tags.txt [$($lines -join ' / ')] keeps all three=$all"
    if ($a -and $b -and $c -and $all -and $lines.Count -eq 4) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Stop-App $script:second; Remove-Fresh; Remove-Item $dir -Recurse -Force -ErrorAction SilentlyContinue }
}

Run-Check 'tags-follow-outside' {
  # A file tagged (tags.txt written beforehand, the Tags column on through folders.txt) and renamed outside filebox
  # while its folder is shown: the shell's rename notification moves the entry, and the cell shows under the new name.
  $dir = Join-Path $env:TEMP "filebox-smoke-tags3-$PID"
  Remove-Item $dir -Recurse -Force -ErrorAction SilentlyContinue
  New-Item -ItemType Directory -Path $dir -Force | Out-Null
  foreach ($n in 'a', 'b') { [IO.File]::WriteAllText((Join-Path $dir "$n.txt"), $n) }
  try {
    $script:fake = Join-Path $env:TEMP "filebox-smoke-appdata-$PID"
    New-Profile $script:fake
    [IO.File]::WriteAllText((Join-Path $script:fake 'filebox\folders.txt'), "format=1`ndetails`t0`t0`t-`t0:280,61441:200`t$dir`n")
    [IO.File]::WriteAllText((Join-Path $script:fake 'filebox\tags.txt'), "format=1`n5`tkept`t`t$dir\a.txt`n")
    $appdata = $env:APPDATA
    try { $env:APPDATA = $script:fake; $up = Launch $dir } finally { $env:APPDATA = $appdata }
    if (-not $up) { return @('FAIL', 'no main window') }
    $list = Get-List $script:main
    $cell = { param($name) $r = @([Msaa]::Rows($list) | Where-Object { $_ -like "$name |*" })[0]; if ($r -match 'Tags \(Filebox\): ([^;,|]*)') { $Matches[1].Trim() } else { '' } }
    $before = Wait-Until { (& $cell 'a.txt') -eq 'kept' } 5000
    # Waited on: with 500 ms here 5 of 14 runs missed the rename (twice the list never changed, as in live-update;
    # three times the list changed but no rename reached the window); with 2 s, 7 of 7 passed. Cause not traced.
    Start-Sleep -Milliseconds 2000
    Rename-Item -LiteralPath (Join-Path $dir 'a.txt') -NewName 'moved.txt'
    $after = Wait-Until { (Get-RowNames $list) -contains 'moved.txt' -and (& $cell 'moved.txt') -eq 'kept' } 8000
    $file = Wait-Until { @(Get-TagsFile | Where-Object { $_ -like "*\moved.txt" }).Count -eq 1 } 3000
    $d = "a.txt shows 'kept'=$before; renamed outside to moved.txt -> rows [$((Get-RowNames $list) -join ',')], its cell=$after ('$(& $cell 'moved.txt')'), tags.txt follows=$file [$((Get-TagsFile) -join ' / ')]"
    if ($before -and $after -and $file) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh; Remove-Item $dir -Recurse -Force -ErrorAction SilentlyContinue }
}

Run-Check 'verify-copy' {
  # With Verify copies on, Copy then Paste of three files reports them verified; when a copy changes after it was made
  # (the check adds a byte to b.txt while FILEBOX_VERIFY_DELAY_MS holds the reading back) the message names that file.
  # Ends the clipboard as it was.
  $root = Join-Path $env:TEMP "filebox-smoke-verify-$PID"
  $clip = Save-Clipboard
  $d = @(); $ok = $true
  try {
    foreach ($tamper in '', 'b.txt') {
      Remove-Item $root -Recurse -Force -ErrorAction SilentlyContinue
      $src = Join-Path $root 'src'; $dst = Join-Path $root 'dst'
      New-Item -ItemType Directory -Path $src, $dst -Force | Out-Null
      foreach ($n in 'a', 'b', 'c') { [IO.File]::WriteAllText((Join-Path $src "$n.txt"), "contents of $n") }
      $script:fake = Join-Path $env:TEMP "filebox-smoke-appdata-$PID"
      New-Profile $script:fake
      Set-Content -Path (Join-Path $script:fake 'filebox\settings.ini') -Value "[general]`r`nprofile=default`r`nlanguage=en`r`n[profile default]`r`nverify_copies=true`r`n"
      $appdata = $env:APPDATA
      try {
        $env:APPDATA = $script:fake
        if ($tamper) { $env:FILEBOX_VERIFY_DELAY_MS = '4000' }
        $up = Launch $src
      } finally { $env:APPDATA = $appdata; Remove-Item Env:FILEBOX_VERIFY_DELAY_MS -ErrorAction SilentlyContinue }
      if (-not $up) { return @('FAIL', 'no main window') }
      if (-not (Wait-Until { (Get-Count $script:main) -eq 3 } 5000)) { return @('FAIL', "count=$(Get-Count $script:main)") }
      # Select all, Copy, go to dst, Paste: the commands the keys send.
      $null = Send-Command 75; Start-Sleep -Milliseconds 300; $null = Send-Command 43; Start-Sleep -Milliseconds 300
      $null = Go-Folder $dst 0
      $null = Send-Command 44
      if ($tamper) {
        $made = Join-Path $dst $tamper
        if (-not (Wait-Until { Test-Path $made } 3000)) { return @('FAIL', "no copy of $tamper to change") }
        Start-Sleep -Milliseconds 500   # the copy engine has let go of the file
        [IO.File]::AppendAllText($made, '!')
      }
      $script:dlg = [IntPtr]::Zero
      $box = Wait-Until { $script:dlg = [W]::FindOfProcess([uint32]$script:cur.Id, '#32770'); $script:dlg -ne [IntPtr]::Zero -and (Box-Text $script:dlg) -match 'verified' } 15000
      $text = if ($box) { (Box-Text $script:dlg).Trim() -replace '\s+', ' ' } else { '' }
      $copies = @(Get-ChildItem $dst -File).Count
      $good = if ($tamper) { $text -match '^2 files verified' -and $text -match 'differ from their source: 1' -and $text -match [regex]::Escape((Join-Path $dst 'b.txt')) } else { $text -match '^3 files verified: each copy matches' -and $text -notmatch 'differ' }
      $d += "tamper='$tamper': $copies copies; message '$text'"
      $ok = $ok -and $good -and $copies -eq 3
      Stop-App $script:cur; Remove-Item $script:fake -Recurse -Force -ErrorAction SilentlyContinue
    }
    if ($ok) { @('PASS', ($d -join '; ')) } else { @('FAIL', ($d -join '; ')) }
  } finally { Remove-Fresh; Restore-Clipboard $clip; Remove-Item $root -Recurse -Force -ErrorAction SilentlyContinue }
}

# Dual pane (F9, CMD_DUAL_PANE 101). A scratch profile whose session.txt holds two tabs, started with --restart so the
# saved tabs come back whatever restore_tabs says; -Split adds split=1 (the second tab in the second pane).
function Launch-Dual($a, $b, [switch]$Split, $lang = 'en', $scale, $ini = '') {
  $script:fake = Join-Path $env:TEMP "filebox-smoke-appdata-$PID"
  New-Profile $script:fake
  Set-Content -Path (Join-Path $script:fake 'filebox\settings.ini') -Value "[general]`r`nlanguage=$lang`r`n$ini"
  $s = "tab=$a`r`ntab=$b`r`nactive=0`r`n"; if ($Split) { $s += "split=1`r`n" }
  Set-Content -Path (Join-Path $script:fake 'filebox\session.txt') -Value $s
  Relaunch-Dual $scale
}
# Starts again on the same scratch profile, its session.txt as the last run saved it: with --restart (the saved tabs
# come back), or with $folder, a plain start on that folder (restore_tabs is off in a fresh profile).
function Relaunch-Dual($scale, $folder) {
  $appdata = $env:APPDATA
  try {
    $env:APPDATA = $script:fake
    if ($scale) { $env:FILEBOX_TEXT_SCALE = $scale }
    $argline = if ($folder) { '"{0}"' -f $folder } else { '--restart' }
    $script:cur = Start-Process -FilePath $Exe -ArgumentList $argline -PassThru; $null = $script:cur.Handle
    $script:main = Get-Main $script:cur
  } finally { $env:APPDATA = $appdata; Remove-Item Env:FILEBOX_TEXT_SCALE -ErrorAction SilentlyContinue }
  $script:main -ne [IntPtr]::Zero
}
# The first and the second list by control id (ID_LIST 101, ID_LIST2 1101): the focused one moves between them.
function Get-DualLists { , @([W]::GetDlgItem($script:main, 101), [W]::GetDlgItem($script:main, 1101)) }
function Get-WinRect($h) { $r = New-Object W+RECT; $null = [W]::GetWindowRect($h, [ref]$r); $r }
# The row names a screen reader gets from a list (MSAA).
function Get-AccRows($list) { , @([Msaa]::Rows($list) | ForEach-Object { ($_ -split ' \| ')[0] }) }
# A control's text through WM_GETTEXT (GetWindowText reads nothing from another process's controls).
function Get-CtlText($h) {
  $buf = [Runtime.InteropServices.Marshal]::AllocHGlobal(4096)
  try { $null = [W]::SendMessage($h, 0x0D, [IntPtr]2048, $buf); [Runtime.InteropServices.Marshal]::PtrToStringAnsi($buf) } finally { [Runtime.InteropServices.Marshal]::FreeHGlobal($buf) }
}
function Get-AccName($h) { [Msaa]::Self($h) }
function Test-Apart($r1, $r2) { $r1.R -le $r2.L -or $r2.R -le $r1.L -or $r1.B -le $r2.T -or $r2.B -le $r1.T }
# The rows of every list on screen, as one flat list.
function Get-ShownRows { $s = Get-ShownLists; , @(foreach ($h in $s) { $r = Get-AccRows $h; $r }) }
function Get-ShownLists { $l = Get-DualLists; , @($l | Where-Object { $_ -ne [IntPtr]::Zero -and [W]::IsWindowVisible($_) }) }
function Test-Titled($dir) { Wait-Until { (Get-Title $script:main) -eq (Split-Path $dir -Leaf) } 3000 }

# Window-bound routing: each list shows its own folder to a screen reader; F6 (CMD_FOCUS_NEXT 57) into the second list
# makes the address bar and title follow it, Focus other pane (CMD_FOCUS_OTHER_PANE 105) brings them back; a drag over the second list
# (its own drop target, WM_APP+0x63) marks that list's folder row and nothing in the first.
Run-Check 'dual-routing' {
  $a = Join-Path $env:TEMP "filebox-smoke-dual-a-$PID"; $b = Join-Path $env:TEMP "filebox-smoke-dual-b-$PID"
  New-Item -ItemType Directory -Path (Join-Path $a 'afolder'), (Join-Path $b 'bfolder') -Force | Out-Null
  [IO.File]::WriteAllText((Join-Path $a 'a.txt'), 'a'); [IO.File]::WriteAllText((Join-Path $b 'b.txt'), 'b')
  try {
    if (-not (Launch-Dual $a $b -Split)) { return @('FAIL', 'no main window within 5 s') }
    # The second list is made as the startup finishes, after the window shows.
    $rows = Wait-Until { $l = Get-DualLists; ((Get-AccRows $l[0]) -join ',') -match 'afolder' -and ((Get-AccRows $l[1]) -join ',') -match 'bfolder' } 6000
    $l = Get-DualLists
    $r1 = (Get-AccRows $l[0]) -join ','; $r2 = (Get-AccRows $l[1]) -join ','
    $title = { Get-Title $script:main }
    $addr = { Get-CtlText ([W]::GetDlgItem($script:main, 100)) }
    $startA = Wait-Until { (& $title) -like "$(Split-Path $a -Leaf)*" } 4000; $t0 = & $title
    $where = { $f = [SuggestAcc]::Focus($script:main); if ($f -eq $l[0]) { 'list1' } elseif ($f -eq $l[1]) { 'list2' } elseif ($f -eq [W]::GetDlgItem($script:main, 100)) { 'addr' } else { "$f" } }
    $f0 = & $where
    $n = 0; $toB = $false
    while (-not $toB -and $n -lt 10) { $null = Send-Command 57; $n++; $toB = Wait-Until { (& $title) -like "$(Split-Path $b -Leaf)*" } 400 }
    $null = Wait-Until { (& $addr) -eq $b } 2000; $addrB = & $addr; $f1 = & $where
    $null = Send-Command 105
    $backA = Wait-Until { (& $title) -like "$(Split-Path $a -Leaf)*" } 2000
    $null = Wait-Until { (& $addr) -eq $a } 2000; $addrA = & $addr; $f2 = & $where
    # The drag over the second list's folder row.
    $names = Get-RowNames $l[1]; $fi = [Array]::IndexOf($names, 'bfolder')
    $ir = [W]::ItemRect($l[1], $fi)
    $at = [IntPtr]((($ir.L + 20) -band 0xFFFF) -bor ((([int](($ir.T + $ir.B) / 2)) -band 0xFFFF) -shl 16))
    $e = [int][W]::SendMessage($l[1], 0x8063, [IntPtr]0, $at)
    $m2 = [int][W]::SendMessage($l[1], 0x8063, [IntPtr]2, [IntPtr]::Zero) - 1
    $m1 = [int][W]::SendMessage($l[0], 0x8063, [IntPtr]2, [IntPtr]::Zero) - 1
    $null = [W]::SendMessage($l[1], 0x8063, [IntPtr]1, [IntPtr]::Zero)
    $m2left = [int][W]::SendMessage($l[1], 0x8063, [IntPtr]2, [IntPtr]::Zero) - 1
    $d = "rows first=[$r1] second=[$r2]; start on a=$startA ('$t0', focus $f0 -> $f1 -> $f2); F6 x$n -> second list's folder in title=$toB address='$addrB'; Focus other pane -> a=$backA address='$addrA'; drag effect $e, marked second=$m2 (folder row $fi) first=$m1, after leave=$m2left"
    if ($rows -and $startA -and $toB -and $addrB -eq $b -and $backA -and $addrA -eq $a -and $e -gt 0 -and $m2 -eq $fi -and $m1 -lt 0 -and $m2left -lt 0) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh; Remove-Item $a, $b -Recurse -Force -ErrorAction SilentlyContinue }
}

# F9 by WM_COMMAND puts the second tab beside the first: two lists that do not overlap, named "First pane: ..." and
# "Second pane: ..." for a screen reader, nothing unnamed on screen; the session says split=1 and a restart brings
# both back. At 225 % text in Arabic the captions above the lists hold a line of the list's font, and the first pane
# is on the right.
Run-Check 'dual-pane' {
  $a = Join-Path $env:TEMP "filebox-smoke-dual-a-$PID"; $b = Join-Path $env:TEMP "filebox-smoke-dual-b-$PID"
  New-Item -ItemType Directory -Path $a, $b -Force | Out-Null
  [IO.File]::WriteAllText((Join-Path $a 'a.txt'), 'a'); [IO.File]::WriteAllText((Join-Path $b 'b.txt'), 'b')
  try {
    if (-not (Launch-Dual $a $b)) { return @('FAIL', 'no main window within 5 s') }
    $null = Wait-Until { (Get-Count $script:main) -eq 1 } 4000
    $null = Send-Command 101
    $two = Wait-Until { $l = Get-DualLists; $l[1] -ne [IntPtr]::Zero -and [W]::IsWindowVisible($l[1]) -and ((Get-AccRows $l[1]) -contains 'b.txt') } 5000
    $l = Get-DualLists
    $ra = Get-WinRect $l[0]; $rb = Get-WinRect $l[1]
    $apart = (Test-Apart $ra $rb) -and ($ra.R - $ra.L) -gt 100 -and ($rb.R - $rb.L) -gt 100 -and ($ra.B - $ra.T) -gt 50 -and ($rb.B - $rb.T) -gt 50
    $n1 = Get-AccName $l[0]; $n2 = Get-AccName $l[1]
    $unnamed = @(Get-Unnamed $script:main)
    $ses = Join-Path $script:fake 'filebox\session.txt'
    $saved = Wait-Until { (Get-Content -LiteralPath $ses -Raw) -match 'split=1' } 5000
    # Swap panes (102) trades places and keeps the focus; again puts them back.
    $null = Send-Command 102; Start-Sleep -Milliseconds 400
    $swapped = (Get-WinRect $l[0]).L -gt (Get-WinRect $l[1]).L -and (Test-Titled $a)
    $null = Send-Command 102; Start-Sleep -Milliseconds 400
    # F9 off from the first pane, on again (the kept second list), off from the second pane (its tab stays).
    $null = Send-Command 101
    $off1 = (Wait-Until { (Get-ShownLists).Count -eq 1 } 3000) -and (Test-Titled $a)
    $null = Send-Command 101
    $on2 = Wait-Until { (Get-ShownLists).Count -eq 2 } 3000
    $null = Send-Command 105
    $toB = Test-Titled $b
    $null = Send-Command 101
    $off2 = (Wait-Until { $s = Get-ShownLists; $s.Count -eq 1 -and ((Get-AccRows $s[0]) -contains 'b.txt') } 3000) -and (Test-Titled $b) -and (Test-Answers)
    # On again from b, then the focus into the second pane: the session says so and a restart brings it back.
    $null = Send-Command 101
    $null = Wait-Until { (Get-ShownLists).Count -eq 2 } 3000
    $null = Send-Command 105
    $second = (Test-Titled $a) -and (Wait-Until { (Get-Content -LiteralPath $ses -Raw) -match 'split_focus=second' } 5000)
    Stop-App $script:cur
    $rl = Relaunch-Dual
    $back = $rl -and (Wait-Until { $r = Get-ShownRows; (Get-ShownLists).Count -eq 2 -and $r -contains 'a.txt' -and $r -contains 'b.txt' } 6000) -and (Test-Titled $a)
    $bt = Get-Title $script:main; $bs = (Get-ShownLists).Count
    # The kill below skips the save at close: wait for the session saved with the split.
    $null = Wait-Until { (Get-Content -LiteralPath $ses -Raw) -match 'split=1' } 5000; $bses = (Get-Content -LiteralPath $ses) -join ' / '
    Stop-App $script:cur
    # A plain start on a folder (the saved tabs not reopened): dual pane comes back, both panes on that folder.
    $plain = (Relaunch-Dual -folder $b) -and (Wait-Until { $s = Get-ShownLists; $s.Count -eq 2 -and ((Get-AccRows $s[0]) -contains 'b.txt') -and ((Get-AccRows $s[1]) -contains 'b.txt') } 6000)
    Stop-App $script:cur
    $d = "F9 -> second list showing b=$two, apart=$apart ([$($ra.L),$($ra.T),$($ra.R),$($ra.B)] [$($rb.L),$($rb.T),$($rb.R),$($rb.B)]), names '$n1' / '$n2', unnamed: $($unnamed -join '; '); session split=1 saved=$saved; swap=$swapped; F9 off from the first=$off1, on again=$on2, to b=$toB, off from the second keeps b=$off2; focus second saved=$second, restart shows both with the focus back in a=$back (title '$bt', shown $bs, session [$bses]); plain start on a folder shows two lists=$plain"
    if (-not ($two -and $apart -and $n1 -like 'First pane*' -and $n2 -like 'Second pane*' -and $unnamed.Count -eq 0 -and $saved -and $swapped -and $off1 -and $on2 -and $toB -and $off2 -and $second -and $back -and $plain)) { return @('FAIL', $d) }
    # 225 % text, Arabic, a wide window: one pane first, to read where the list card starts, then F9.
    if (-not (Launch-Dual $a $b -lang 'ar' -scale '225')) { return @('FAIL', "$d; no main window at 225 % in Arabic") }
    $null = Wait-Until { (Get-Count $script:main) -eq 1 } 4000
    if (-not ('FileboxSmoke.Move' -as [type])) { Add-Type -Namespace FileboxSmoke -Name Move -MemberDefinition '[DllImport("user32.dll")] public static extern bool MoveWindow(IntPtr h, int x, int y, int w, int hh, bool repaint);' }
    $null = [FileboxSmoke.Move]::MoveWindow($script:main, 20, 10, 1400, 780, $true); Start-Sleep -Milliseconds 600
    $l = Get-DualLists
    $top0 = (Get-WinRect $l[0]).T
    $null = Send-Command 101
    $two = Wait-Until { $l = Get-DualLists; $l[1] -ne [IntPtr]::Zero -and [W]::IsWindowVisible($l[1]) } 5000
    Start-Sleep -Milliseconds 300
    $l = Get-DualLists
    $ra = Get-WinRect $l[0]; $rb = Get-WinRect $l[1]
    $cap = $ra.T - $top0
    $font = [System.Drawing.Font]::FromHfont([W]::SendMessage($l[0], 0x31, [IntPtr]::Zero, [IntPtr]::Zero))
    $line = [System.Windows.Forms.TextRenderer]::MeasureText('Ag', $font).Height; $font.Dispose()
    $side = $ra.T -eq $rb.T
    $rtl = $ra.L -gt $rb.L
    # Too narrow for two lists side by side: the first above the second. The list keeps 360 px at 225 % (restyle F02),
    # so at the window's minimum width only the folder tree and the preview beside it leave the card that narrow.
    $null = Send-Command 30; $null = Send-Command 24; Start-Sleep -Milliseconds 400
    $null = [FileboxSmoke.Move]::MoveWindow($script:main, 20, 10, 700, 780, $true); Start-Sleep -Milliseconds 600
    $sa = Get-WinRect $l[0]; $sb = Get-WinRect $l[1]
    $stacked = (Test-Apart $sa $sb) -and $sa.B -le $sb.T
    $d += "; 225 % Arabic: second list=$two, caption $cap px for a $line px line, side by side=$side, first pane on the right=$rtl ([$($ra.L)..$($ra.R)] [$($rb.L)..$($rb.R)]); narrow window stacks them=$stacked"
    if ($two -and $cap -ge $line -and $side -and $rtl -and $stacked) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh; Remove-Item $a, $b -Recurse -Force -ErrorAction SilentlyContinue }
}

# Shift+F5 (CMD_COPY_TO_OTHER 103) by WM_COMMAND, the first pane focused: the selected file is copied into the second
# pane's folder and shows in the second list (MSAA); one Ctrl+Z (63) takes it out of both. The undo sends the copy to
# the Recycle Bin, so the check removes it from there.
Run-Check 'dual-copy' {
  $a = Join-Path $env:TEMP "filebox-smoke-dual-a-$PID"; $b = Join-Path $env:TEMP "filebox-smoke-dual-b-$PID"
  $name = "dualcopy-$PID.txt"
  New-Item -ItemType Directory -Path $a, $b -Force | Out-Null
  [IO.File]::WriteAllText((Join-Path $a $name), 'copy me'); [IO.File]::WriteAllText((Join-Path $b 'keep.txt'), 'keep')
  try {
    if (-not (Launch-Dual $a $b -Split)) { return @('FAIL', 'no main window within 5 s') }
    $ready = Wait-Until { $l = Get-DualLists; ((Get-AccRows $l[0]) -contains $name) -and ((Get-AccRows $l[1]) -contains 'keep.txt') } 6000
    $l = Get-DualLists
    if (-not $ready) { $r2 = Get-WinRect $l[1]; return @('FAIL', "rows first=[$((Get-AccRows $l[0]) -join ',')] second=[$((Get-AccRows $l[1]) -join ',')] (LVM rows $(Get-RowNames $l[1] | Select-Object -First 5), visible $([W]::IsWindowVisible($l[1])) [$($r2.L),$($r2.T),$($r2.R),$($r2.B)]), title '$(Get-Title $script:main)', status '$(Get-Status)', session [$((Get-Content -LiteralPath (Join-Path $script:fake 'filebox\session.txt')) -join ' / ')], tabs $(Get-Title ([W]::GetDlgItem($script:main, 102)))") }
    Select-Rows $l[0] @($name) $name
    $null = Send-Command 103
    $copied = Wait-Until { Test-Path -LiteralPath (Join-Path $b $name) } 8000
    $listed = Wait-Until { (Get-AccRows $l[1]) -contains $name } 6000
    $kept = Test-Path -LiteralPath (Join-Path $a $name)
    $status = Get-Status
    $null = Send-Command 63
    $gone = Wait-Until { -not (Test-Path -LiteralPath (Join-Path $b $name)) } 8000
    $unlisted = Wait-Until { -not ((Get-AccRows $l[1]) -contains $name) } 6000
    # Shift+F7 (CMD_MOVE_TO_OTHER 104): out of the first folder and list, into the second; Ctrl+Z moves it back.
    $null = Wait-Until { (Get-RowNames $l[0]) -contains $name } 3000
    Select-Rows $l[0] @($name) $name
    $null = Send-Command 104
    $moved = Wait-Until { (Test-Path -LiteralPath (Join-Path $b $name)) -and -not (Test-Path -LiteralPath (Join-Path $a $name)) } 8000
    $mlisted = Wait-Until { ((Get-AccRows $l[1]) -contains $name) -and -not ((Get-AccRows $l[0]) -contains $name) } 6000
    $null = Send-Command 63
    $mback = Wait-Until { (Test-Path -LiteralPath (Join-Path $a $name)) -and -not (Test-Path -LiteralPath (Join-Path $b $name)) } 8000
    $mrelisted = Wait-Until { ((Get-AccRows $l[0]) -contains $name) -and -not ((Get-AccRows $l[1]) -contains $name) } 6000
    $d = "Shift+F5 -> in the second folder=$copied, in the second list=$listed, source kept=$kept, status '$status'; Ctrl+Z -> gone from the folder=$gone, from the list=$unlisted; Shift+F7 -> moved=$moved, lists follow=$mlisted; Ctrl+Z -> back=$mback, lists follow=$mrelisted"
    if ($copied -and $listed -and $kept -and $gone -and $unlisted -and $moved -and $mlisted -and $mback -and $mrelisted) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally {
    Remove-Fresh
    # The undone copy, out of the Recycle Bin: its $R file and its $I record.
    try {
      foreach ($it in @((New-Object -ComObject Shell.Application).NameSpace(10).Items())) {
        if ($it.Name -eq $name -or $it.Name -eq [IO.Path]::GetFileNameWithoutExtension($name)) {
          $r = $it.Path
          if ($r -and (Split-Path $r -Leaf) -like '$R*') {
            Remove-Item -LiteralPath $r -Force -ErrorAction SilentlyContinue
            Remove-Item -LiteralPath (Join-Path (Split-Path $r -Parent) ('$I' + (Split-Path $r -Leaf).Substring(2))) -Force -ErrorAction SilentlyContinue
          }
        }
      }
    } catch {}
    Remove-Item $a, $b -Recurse -Force -ErrorAction SilentlyContinue
  }
}

# The shell copy engine's own windows for a job run off the window thread (design risk R9): a copy big enough to show
# progress plus one name that exists in the other folder. Its windows must be owned by the main window, the main window
# must answer while they wait, and once they are answered the job's result must land (status, enabled window, undo).
Add-Type -ReferencedAssemblies System.Drawing @'
using System; using System.Text; using System.Runtime.InteropServices; using System.Collections.Generic;
public static class EngineUi {
  delegate bool EnumProc(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] static extern bool EnumWindows(EnumProc f, IntPtr l);
  [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern int GetClassName(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] static extern IntPtr GetWindow(IntPtr h, uint cmd);
  // Visible top-level windows of `pid` other than `main` and Windows' "UAC" ones: (window, class, owner, thread).
  public static List<Tuple<IntPtr, string, IntPtr, uint>> Others(uint pid, IntPtr main) {
    var r = new List<Tuple<IntPtr, string, IntPtr, uint>>();
    EnumWindows((h, l) => {
      uint p; uint t = GetWindowThreadProcessId(h, out p);
      if (p != pid || h == main || !IsWindowVisible(h)) return true;
      var s = new StringBuilder(64); GetClassName(h, s, 64);
      if (s.ToString().StartsWith("UAC")) return true;
      r.Add(Tuple.Create(h, s.ToString(), GetWindow(h, 4), t));
      return true;
    }, IntPtr.Zero);
    return r;
  }
  public static uint Thread(IntPtr h) { uint p; return GetWindowThreadProcessId(h, out p); }
  [StructLayout(LayoutKind.Sequential)] public struct POINT { public int X, Y; }
  [DllImport("user32.dll")] static extern bool ScreenToClient(IntPtr h, ref POINT p);
  // A screen point in `h`'s client coordinates, packed as a mouse message's lParam.
  public static IntPtr ClientPoint(IntPtr h, int x, int y) { var p = new POINT { X = x, Y = y }; ScreenToClient(h, ref p); return (IntPtr)(((p.Y & 0xFFFF) << 16) | (p.X & 0xFFFF)); }
  // The background colours of a list's capture below `top`: each pixel row's most frequent colour, which a row's
  // text never is (one sampled column is: on a narrow list the longest cell text crosses it). The last 24 rows, where
  // a horizontal scroll bar sits, are left out.
  public static HashSet<int> Column(System.Drawing.Bitmap b, int top) {
    var r = new HashSet<int>(); var n = new Dictionary<int, int>();
    for (int y = top; y < b.Height - 24; y++) {
      n.Clear(); int best = 0, most = 0;
      for (int x = 0; x < b.Width; x += 2) { int c = b.GetPixel(x, y).ToArgb() & 0xFFFFFF, k; n.TryGetValue(c, out k); n[c] = ++k; if (k > most) { most = k; best = c; } }
      r.Add(best);
    }
    return r;
  }
}
'@
Run-Check 'dual-engine-ui' {
  $a = Join-Path $env:TEMP "filebox-smoke-dual-a-$PID"; $b = Join-Path $env:TEMP "filebox-smoke-dual-b-$PID"
  New-Item -ItemType Directory -Path $a, $b -Force | Out-Null
  $big = Join-Path $a 'big.bin'
  $fs = [IO.File]::Create($big); $buf = New-Object byte[] (1MB); (New-Object Random 7).NextBytes($buf); for ($i = 0; $i -lt 768; $i++) { $fs.Write($buf, 0, $buf.Length) }; $fs.Close()
  [IO.File]::WriteAllText((Join-Path $a 'clash.txt'), 'new'); [IO.File]::WriteAllText((Join-Path $b 'clash.txt'), 'old')
  try {
    if (-not (Launch-Dual $a $b -Split)) { return @('FAIL', 'no main window within 5 s') }
    $null = Wait-Until { $l = Get-DualLists; ((Get-AccRows $l[0]) -contains 'big.bin') -and ((Get-AccRows $l[1]) -contains 'clash.txt') } 6000
    $l = Get-DualLists
    Select-Rows $l[0] @('big.bin', 'clash.txt') 'big.bin'
    $before = Get-Status
    $null = Send-Command 103
    $seen = @{}; $answers = $true; $enabledWhile = $null; $closed = @()
    $t0 = [Environment]::TickCount
    while ([Environment]::TickCount - $t0 -lt 60000) {
      $o = [EngineUi]::Others([uint32]$script:cur.Id, $script:main)
      foreach ($w in $o) { $k = "$($w.Item2) owner=$(if ($w.Item3 -eq $script:main) { 'main' } else { $w.Item3 }) samethread=$($w.Item4 -eq [EngineUi]::Thread($script:main))"; $seen[$k] = 1 }
      if ($o.Count -gt 0) { $answers = $answers -and (Test-Answers); if ($null -eq $enabledWhile) { $enabledWhile = [W]::IsWindowEnabled($script:main) } }
      # A conflict waits for an answer: the engine's window closed by WM_CLOSE (its Cancel).
      if ($o.Count -gt 0 -and [Environment]::TickCount - $t0 -gt 8000) { foreach ($w in $o) { $null = [W]::PostMessage($w.Item1, 0x10, [IntPtr]::Zero, [IntPtr]::Zero); $closed += $w.Item2 } }
      if ((Get-Status) -match 'other pane|skipped|Cancelled' -and $o.Count -eq 0) { break }
      Start-Sleep -Milliseconds 200
    }
    $status = Get-Status
    $enabled = [W]::IsWindowEnabled($script:main)
    $inB = @(Get-ChildItem -LiteralPath $b | ForEach-Object { "$($_.Name)=$($_.Length)" }) -join ','
    $null = Send-Command 63
    $null = Wait-Until { -not (Test-Path -LiteralPath (Join-Path $b 'big.bin')) } 8000
    $after = @(Get-ChildItem -LiteralPath $b | ForEach-Object { "$($_.Name)=$($_.Length)" }) -join ','
    $d = "windows [$(@($seen.Keys) -join '; ')]; main answered while up=$answers; main enabled while up=$enabledWhile; closed by WM_CLOSE [$($closed -join ',')]; status '$before' -> '$status'; enabled after=$enabled; second folder [$inB]; after Ctrl+Z [$after]"
    if ($seen.Count -gt 0 -and $answers -and $enabled -and $status -ne $before) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally {
    Remove-Fresh
    Remove-Item $a, $b -Recurse -Force -ErrorAction SilentlyContinue
  }
}

# The full MSAA rows of a list: "name | description | value" (the description holds "Column: value" of each column).
function Get-AccFull($list) { @([Msaa]::Rows($list)) }
function Set-Time($p, $t) { [IO.File]::SetLastWriteTime($p, $t) }
# Folder compare in dual pane (CMD_COMPARE 120, Shift+F9): a, b, c, e in the first folder; b (10 s newer), c (same),
# d, e (same size and time, other bytes) in the second. The Compare column over MSAA in both panes, Differences only
# (122) holds c back in both, a contrast theme draws no tint and the same texts, and Compare file contents (123) marks e.
function Test-Compare($a, $b, [switch]$Contrast) {
  if ($Contrast) { $env:FILEBOX_HIGH_CONTRAST = '1' }
  try { $up = Launch-Dual $a $b -Split } finally { Remove-Item Env:FILEBOX_HIGH_CONTRAST -ErrorAction SilentlyContinue }
  if (-not $up) { return 'no main window within 5 s' }
  $null = Wait-Until { $l = Get-DualLists; ((Get-AccRows $l[0]) -contains 'a.txt') -and ((Get-AccRows $l[1]) -contains 'd.txt') } 6000
  $l = Get-DualLists
  Start-Sleep -Milliseconds 300
  $plain = @(0, 1 | ForEach-Object { $bmp = Get-WindowBitmap $l[$_]; , [EngineUi]::Column($bmp, 40); $bmp.Dispose() })
  $title = Get-Title $script:main
  $null = Send-Command 120
  $row = { param($h, $n) @(Get-AccFull $h | Where-Object { ($_ -split ' \| ')[0] -eq $n }) -join '' }
  $want1 = @{ 'a.txt' = 'Only here'; 'b.txt' = 'Older here'; 'c.txt' = 'Same' }; $want2 = @{ 'b.txt' = 'Newer here'; 'c.txt' = 'Same'; 'd.txt' = 'Only here' }
  $ok = Wait-Until { $all = $true; foreach ($k in $want1.Keys) { $all = $all -and ((& $row $l[0] $k) -match "Compare: $($want1[$k])") }; foreach ($k in $want2.Keys) { $all = $all -and ((& $row $l[1] $k) -match "Compare: $($want2[$k])") }; $all } 8000
  $texts = "first [$(@(Get-AccFull $l[0]) -join ' / ')] second [$(@(Get-AccFull $l[1]) -join ' / ')]"
  Start-Sleep -Milliseconds 300
  $marked = @(0, 1 | ForEach-Object { $bmp = Get-WindowBitmap $l[$_]; , [EngineUi]::Column($bmp, 40); $bmp.Dispose() })
  $new = @(0, 1 | ForEach-Object { $k = $_; @($marked[$k] | Where-Object { -not $plain[$k].Contains($_) }).Count })
  $stay = (Get-Title $script:main) -eq $title
  $status = Get-Status
  $null = Send-Command 122
  $held = Wait-Until { ((Get-AccRows $l[0]) -notcontains 'c.txt') -and ((Get-AccRows $l[1]) -notcontains 'c.txt') -and ((Get-AccRows $l[0]) -contains 'a.txt') } 5000
  $null = Send-Command 122
  $back = Wait-Until { ((Get-AccRows $l[0]) -contains 'c.txt') -and ((Get-AccRows $l[1]) -contains 'c.txt') } 5000
  $sameE = (& $row $l[0] 'e.txt') -match 'Compare: Same'
  $null = Send-Command 123
  $content = Wait-Until { ((& $row $l[0] 'e.txt') -match 'Compare: Different') -and ((& $row $l[1] 'e.txt') -match 'Compare: Different') } 8000
  $null = Send-Command 123
  # Esc (CMD_ESCAPE 8) in a list ends the compare: the column goes.
  $null = Send-Command 8
  $gone = Wait-Until { -not ((Get-AccFull $l[0]) -match 'Compare:') } 5000
  # R5: the first pane in List (CMD_VIEW_LIST 65); a compare shows it in Details (LVM_GETVIEW 0x108F: 1) and Esc gives
  # List (3) back.
  $view = { [int][W]::SendMessage($l[0], 0x108F, [IntPtr]::Zero, [IntPtr]::Zero) }
  $null = Send-Command 65; $null = Wait-Until { (& $view) -eq 3 } 3000; $v0 = & $view
  $null = Send-Command 120
  $null = Wait-Until { (Get-AccFull $l[0]) -match 'Compare:' } 5000; $v1 = & $view
  $null = Send-Command 8
  $null = Wait-Until { (& $view) -eq 3 } 3000; $v2 = & $view
  Remove-Fresh
  [pscustomobject]@{ Ok = $ok; Texts = $texts; NewColours = $new; Stay = $stay; Status = $status; Held = $held; Back = $back; SameE = $sameE; Content = $content; Gone = $gone; Views = "$v0/$v1/$v2" }
}
Run-Check 'dual-compare' {
  $a = Join-Path $env:TEMP "filebox-smoke-cmp-a-$PID"; $b = Join-Path $env:TEMP "filebox-smoke-cmp-b-$PID"
  New-Item -ItemType Directory -Path $a, $b -Force | Out-Null
  $t = [DateTime]::new(2026, 1, 2, 3, 4, 6)
  foreach ($n in 'a', 'b', 'c') { $p = Join-Path $a "$n.txt"; [IO.File]::WriteAllText($p, $n); Set-Time $p $t }
  foreach ($n in 'b', 'c', 'd') { $p = Join-Path $b "$n.txt"; [IO.File]::WriteAllText($p, $n); Set-Time $p $t }
  Set-Time (Join-Path $b 'b.txt') $t.AddSeconds(10)
  [IO.File]::WriteAllText((Join-Path $a 'e.txt'), 'abcd'); [IO.File]::WriteAllText((Join-Path $b 'e.txt'), 'abce'); Set-Time (Join-Path $a 'e.txt') $t; Set-Time (Join-Path $b 'e.txt') $t
  try {
    $n = Test-Compare $a $b
    if ($n -is [string]) { return @('FAIL', $n) }
    $c = Test-Compare $a $b -Contrast
    if ($c -is [string]) { return @('FAIL', "contrast: $c") }
    $d = "views List/Details/List=$($n.Views); texts=$($n.Ok) ($($n.Texts)); tint colours added first/second=$($n.NewColours -join '/'); title kept=$($n.Stay); status '$($n.Status)'; Differences only holds c back in both=$($n.Held), off brings it back=$($n.Back); e Same by size and time=$($n.SameE), Different by content=$($n.Content); Esc ends it=$($n.Gone); contrast: texts=$($c.Ok), tint colours added=$($c.NewColours -join '/')"
    $pass = $n.Views -eq '3/1/3' -and $n.Ok -and $n.NewColours[0] -gt 0 -and $n.NewColours[1] -gt 0 -and $n.Stay -and $n.Status -match 'Compare:' -and $n.Held -and $n.Back -and $n.SameE -and $n.Content -and $n.Gone -and $c.Ok -and $c.NewColours[0] -eq 0 -and $c.NewColours[1] -eq 0
    if ($pass) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh; Remove-Item $a, $b -Recurse -Force -ErrorAction SilentlyContinue }
}

# Sync (CMD_SYNC 121, Ctrl+F9), first to second: the plan rows over MSAA, Run, the second folder then holds what the
# first had newer or alone (whole folder copied, the older file replaced), what was only in the second is still there,
# the clash is skipped; Ctrl+Z (63) puts the second folder back as it was, the replaced file's own bytes included.
function Get-Tree($dir) { @(Get-ChildItem -LiteralPath $dir -Recurse -Force | Sort-Object FullName | ForEach-Object { $r = $_.FullName.Substring($dir.Length + 1); if ($_.PSIsContainer) { "$r\" } else { "$r=$([IO.File]::ReadAllText($_.FullName))" } }) -join ', ' }
Run-Check 'dual-sync' {
  $a = Join-Path $env:TEMP "filebox-smoke-sync-a-$PID"; $b = Join-Path $env:TEMP "filebox-smoke-sync-b-$PID"
  New-Item -ItemType Directory -Path $a, $b, (Join-Path $a 'sub'), (Join-Path $b 'x') -Force | Out-Null
  $t = [DateTime]::new(2026, 1, 2, 3, 4, 6)
  $put = { param($p, $text, $when) [IO.File]::WriteAllText($p, $text); Set-Time $p $when }
  & $put (Join-Path $a 'new.txt') 'new' $t.AddHours(1); & $put (Join-Path $b 'new.txt') 'old' $t
  & $put (Join-Path $a 'only.txt') 'only' $t; & $put (Join-Path $a 'sub\deep.txt') 'deep' $t
  & $put (Join-Path $a 'same.txt') 'same' $t; & $put (Join-Path $b 'same.txt') 'same' $t
  & $put (Join-Path $b 'keep.txt') 'keep' $t; & $put (Join-Path $a 'x') 'file' $t
  $beforeA = Get-Tree $a; $beforeB = Get-Tree $b
  try {
    if (-not (Launch-Dual $a $b -Split -ini "profile=default`r`n[profile default]`r`nverify_copies=true`r`n")) { return @('FAIL', 'no main window within 5 s') }
    $null = Wait-Until { $l = Get-DualLists; ((Get-AccRows $l[0]) -contains 'only.txt') -and ((Get-AccRows $l[1]) -contains 'keep.txt') } 6000
    $l = Get-DualLists
    $null = Send-Command 121
    $script:dlg = [IntPtr]::Zero
    $null = Wait-Until { $script:dlg = [Fit]::Top([uint32]$script:cur.Id, 'FileboxSync'); $script:dlg -ne [IntPtr]::Zero } 5000
    if ($script:dlg -eq [IntPtr]::Zero) { return @('FAIL', "the dialog did not open; status '$(Get-Status)'") }
    $plan = [W]::FindWindowEx($script:dlg, [IntPtr]::Zero, 'SysListView32', [NullString]::Value)
    $rowsOk = Wait-Until { $r = @(Get-AccFull $plan) -join ' / '; $r -match 'Copy \| .*only\.txt' -and $r -match 'Copy \| .*sub' -and $r -match 'Replace \| .*new\.txt' -and $r -match 'Skip \| .*x' } 8000
    $rows = @(Get-AccFull $plan) -join ' / '
    $named = [Msaa]::Self($plan)
    $null = [W]::PostMessage($script:dlg, 0x111, [IntPtr]1, [IntPtr]::Zero)  # Run (IDOK)
    $want = "keep.txt=keep, new.txt=new, only.txt=only, same.txt=same, sub\, sub\deep.txt=deep, x\"
    $synced = Wait-Until { (Get-Tree $b) -eq $want } 15000
    $afterB = Get-Tree $b
    # Verify copies is on: the sync's copies (only.txt, sub\deep.txt and the replaced new.txt) are read back.
    $verified = Wait-Until { $script:dlg = [W]::FindOfProcess([uint32]$script:cur.Id, '#32770'); $script:dlg -ne [IntPtr]::Zero -and (Box-Text $script:dlg) -match 'verified' } 15000
    $vt = if ($verified) { (Box-Text $script:dlg).Trim() -replace '\s+', ' ' } else { '' }
    if ($verified) { $null = [W]::PostMessage($script:dlg, 0x10, [IntPtr]::Zero, [IntPtr]::Zero); $null = Wait-Until { [W]::FindOfProcess([uint32]$script:cur.Id, '#32770') -eq [IntPtr]::Zero } 3000 }
    # The dialog started a compare; the sync redoes it, so the copies now read Same in the second pane.
    $rowOf = { param($h, $n) @(Get-AccFull $h | Where-Object { ($_ -split ' \| ')[0] -eq $n }) -join '' }
    $again = Wait-Until { ((& $rowOf $l[1] 'only.txt') -match 'Compare: Same') -and ((& $rowOf $l[1] 'new.txt') -match 'Compare: Same') } 8000
    $engine = @([EngineUi]::Others([uint32]$script:cur.Id, $script:main) | ForEach-Object { $_.Item2 }) -join ','
    $status = ''; $null = Wait-Until { ($script:status = Get-Status) -match 'Sync:' } 5000; $status = $script:status
    $aKept = (Get-Tree $a) -eq $beforeA
    $null = Send-Command 63
    $undone = Wait-Until { (Get-Tree $b) -eq $beforeB } 15000
    $d = "plan rows=$rowsOk [$rows] list named '$named'; Run -> second [$afterB] matches=$synced, first unchanged=$aKept, verify '$vt', recompared Same=$again, status '$status', engine windows left [$engine]; Ctrl+Z -> second back to [$(Get-Tree $b)]=$undone"
    if ($rowsOk -and $named -and $synced -and $aKept -and $vt -match '^3 files verified' -and $again -and $status -match 'Sync:' -and $undone) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally {
    $p = $script:cur
    Remove-Fresh
    # The undone copies, out of the Recycle Bin: their $R files and $I records.
    try {
      foreach ($it in @((New-Object -ComObject Shell.Application).NameSpace(10).Items())) {
        if (@('only.txt', 'only', 'sub', 'new.txt', 'new') -contains $it.Name -and (Split-Path $it.Path -Leaf) -like '$R*') {
          $orig = ''; try { $orig = $it.ExtendedProperty('System.Recycle.DeletedFrom') } catch {}
          if ($orig -eq $b) {
            Remove-Item -LiteralPath $it.Path -Recurse -Force -ErrorAction SilentlyContinue
            Remove-Item -LiteralPath (Join-Path (Split-Path $it.Path -Parent) ('$I' + (Split-Path $it.Path -Leaf).Substring(2))) -Force -ErrorAction SilentlyContinue
          }
        }
      }
    } catch {}
    Remove-Item $a, $b -Recurse -Force -ErrorAction SilentlyContinue
  }
}

# The divider between the panes: dragged by window messages (WM_LBUTTONDOWN on it, WM_MOUSEMOVE, WM_LBUTTONUP), then
# moved from the keyboard (CMD_WIDEN_PANE 124, Alt+F9); both lists' rectangles change, and come back after a restart.
Run-Check 'dual-divider' {
  $a = Join-Path $env:TEMP "filebox-smoke-div-a-$PID"; $b = Join-Path $env:TEMP "filebox-smoke-div-b-$PID"
  New-Item -ItemType Directory -Path $a, $b -Force | Out-Null
  try {
    if (-not (Launch-Dual $a $b -Split)) { return @('FAIL', 'no main window within 5 s') }
    Start-Sleep -Milliseconds 800
    $l = Get-DualLists
    $r0 = Get-WinRect $l[0]; $r1 = Get-WinRect $l[1]
    $x = [int](($r0.R + $r1.L) / 2); $y = [int](($r0.T + $r0.B) / 2)
    $null = [W]::SendMessage($script:main, 0x201, [IntPtr]1, [EngineUi]::ClientPoint($script:main, $x, $y))
    $null = [W]::SendMessage($script:main, 0x200, [IntPtr]1, [EngineUi]::ClientPoint($script:main, $x - 120, $y))
    $null = [W]::SendMessage($script:main, 0x202, [IntPtr]0, [EngineUi]::ClientPoint($script:main, $x - 120, $y))
    Start-Sleep -Milliseconds 300
    $d0 = Get-WinRect $l[0]; $d1 = Get-WinRect $l[1]
    $dragged = ($d0.R -lt $r0.R - 100) -and ($d1.L -lt $r1.L - 100)
    # The focused (first) pane widens by a tenth of the width.
    $null = Send-Command 124
    Start-Sleep -Milliseconds 300
    $k0 = Get-WinRect $l[0]; $k1 = Get-WinRect $l[1]
    $keyed = ($k0.R -gt $d0.R + 20) -and ($k1.L -gt $d1.L + 20)
    $saved = Wait-Until { (Get-Content -LiteralPath (Join-Path $script:fake 'filebox\session.txt') -Raw) -match 'split_ratio=(\d+)' -and [int]$Matches[1] -ne 500 } 5000
    $ratio = if ((Get-Content -LiteralPath (Join-Path $script:fake 'filebox\session.txt') -Raw) -match 'split_ratio=(\d+)') { $Matches[1] } else { '' }
    Stop-App $script:cur; Start-Sleep -Milliseconds 300
    if (-not (Relaunch-Dual)) { return @('FAIL', 'no main window after the restart') }
    $null = Wait-Until { (Get-ShownLists).Count -eq 2 } 5000
    Start-Sleep -Milliseconds 800
    $l = Get-DualLists
    $a0 = Get-WinRect $l[0]; $a1 = Get-WinRect $l[1]
    $restored = [Math]::Abs(($a0.R - $a0.L) - ($k0.R - $k0.L)) -le 3 -and [Math]::Abs(($a1.R - $a1.L) - ($k1.R - $k1.L)) -le 3
    $d = "lists [$($r0.L)-$($r0.R) | $($r1.L)-$($r1.R)]; dragged 120 px -> [$($d0.L)-$($d0.R) | $($d1.L)-$($d1.R)] changed=$dragged; Alt+F9 -> [$($k0.L)-$($k0.R) | $($k1.L)-$($k1.R)] changed=$keyed; split_ratio=$ratio saved=$saved; after a restart [$($a0.L)-$($a0.R) | $($a1.L)-$($a1.R)] same widths=$restored"
    if ($dragged -and $keyed -and $saved -and $restored) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh; Remove-Item $a, $b -Recurse -Force -ErrorAction SilentlyContinue }
}

# Closing tabs with dual pane on (CMD_CLOSE_TAB 11): with three tabs, closing the focused one keeps two lists on the
# two tabs left; closing the focused one again leaves one tab, and dual pane ends with it on screen.
Run-Check 'dual-close-tab' {
  $a = Join-Path $env:TEMP "filebox-smoke-dual-a-$PID"; $b = Join-Path $env:TEMP "filebox-smoke-dual-b-$PID"; $c = Join-Path $env:TEMP "filebox-smoke-dual-c-$PID"
  New-Item -ItemType Directory -Path $a, $b, $c -Force | Out-Null
  foreach ($x in 'a', 'b', 'c') { [IO.File]::WriteAllText((Join-Path (Get-Variable $x -ValueOnly) "$x.txt"), $x) }
  $script:fake = Join-Path $env:TEMP "filebox-smoke-appdata-$PID"
  New-Profile $script:fake
  Set-Content -Path (Join-Path $script:fake 'filebox\session.txt') -Value "tab=$a`r`ntab=$b`r`ntab=$c`r`nactive=0`r`nsplit=1`r`n"
  try {
    if (-not (Relaunch-Dual)) { return @('FAIL', 'no main window within 5 s') }
    $rows = { Get-ShownRows }
    $ready = Wait-Until { $r = & $rows; $r -contains 'a.txt' -and $r -contains 'b.txt' } 6000
    $null = Send-Command 11
    $two = (Wait-Until { $r = & $rows; (Get-ShownLists).Count -eq 2 -and $r -contains 'b.txt' -and $r -contains 'c.txt' -and $r -notcontains 'a.txt' } 5000) -and (Test-Answers)
    $null = Send-Command 11
    $one = (Wait-Until { (Get-ShownLists).Count -eq 1 -and ((& $rows) -contains 'b.txt') } 5000) -and (Test-Answers)
    $d = "three tabs on screen=$ready; close the focused -> two lists on b and c=$two; close again -> one list on b=$one ($((& $rows) -join ','))"
    if ($ready -and $two -and $one) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh; Remove-Item $a, $b, $c -Recurse -Force -ErrorAction SilentlyContinue }
}

# The units beside dual pane act on the pane they are used in (both panes on, a in the first, b in the second):
# 4a  a column width set in the second list, with the focus moved to the first at once (Focus other pane 105 queued
#     behind the menu pick that makes the app read the header), is written under b in folders.txt and a's line stays
#     as it was; after a restart the second list has that width and the first does not.
# 4b  SHA-256 picked from the second list's header: its cells are b's digests, the first list has no such column and
#     only b's three files are read (filebox.hashed); b2.txt rewritten while the first pane has the focus gets its
#     new digest in the second list.
# 4c  Esc in either list gives up a load started in that pane (a server that never answers), the other pane untouched;
#     a click on an address bar suggestion with the second pane focused opens it there, the first pane untouched.
# Verify copies (on in this profile): a Paste into the focused pane's folder, and Shift+F5 into the other pane's
#     folder, each end in "1 file verified".
Run-Check 'dual-units' {
  $a = Join-Path $env:TEMP "filebox-smoke-dual-a-$PID"; $b = Join-Path $env:TEMP "filebox-smoke-dual-b-$PID"
  New-Item -ItemType Directory -Path (Join-Path $b 'other'), $a -Force | Out-Null
  foreach ($n in 'a1', 'a2') { [IO.File]::WriteAllText((Join-Path $a "$n.txt"), "contents of $n") }
  foreach ($n in 'b1', 'b2', 'b3') { [IO.File]::WriteAllText((Join-Path $b "$n.txt"), "contents of $n") }
  $clip = Save-Clipboard
  $silent = Start-SilentServer
  $d = @(); $ok = $true
  try {
    $ini = "profile=default`r`n[profile default]`r`nverify_copies=true`r`n"
    if (-not (Launch-Dual $a $b -Split -ini $ini)) { return @('FAIL', 'no main window within 5 s') }
    $rowsOf = { param($i) $s = Get-DualLists; $r = Get-AccRows $s[$i]; , $r }
    if (-not (Wait-Until { ((& $rowsOf 0) -contains 'a1.txt') -and ((& $rowsOf 1) -contains 'b1.txt') } 6000)) { return @('FAIL', 'the two lists did not show a and b') }
    $l = Get-DualLists
    $hdrOf = { param($i) [W]::FindWindowEx($l[$i], [IntPtr]::Zero, 'SysHeader32', $null) }
    # 4a
    $la0 = Get-FolderLine $a
    $null = Send-Command 105; $inB = Test-Titled $b
    $null = [W]::SendMessage($l[1], 0x101E, [IntPtr]2, [IntPtr]333)
    Right-Click-Header $l[1] (& $hdrOf 1) 0; $null = Wait-Menu 2000; $entries = @([W]::MenuEntries($script:menu)) -join ' / '; $fit = Menu-Pick 'Size column to fit'; $null = Send-Command 105
    $inA = Test-Titled $a
    $null = Wait-Until { (Get-FolderLine $b) -ne '' } 5000
    $la1 = Get-FolderLine $a; $lb1 = Get-FolderLine $b
    $saved = $lb1 -ne '' -and $la1 -eq $la0
    Close-App
    $up = Relaunch-Dual
    $null = $up -and (Wait-Until { ((& $rowsOf 0) -contains 'a1.txt') -and ((& $rowsOf 1) -contains 'b1.txt') } 6000)
    $l = Get-DualLists
    $w1 = Col-Width $l[0] 2; $w2 = Col-Width $l[1] 2
    $back = $up -and [Math]::Abs($w2 - 333) -le 1 -and [Math]::Abs($w1 - 333) -gt 1
    $d += "4a: second focused=$inB, menu '$entries' fit=$fit, focus to first=$inA; a line before '$la0' after '$la1'; b line '$lb1'; after a restart widths first $w1 second $w2"
    $ok = $ok -and $inB -and $fit -and $inA -and $saved -and $back
    # 4b
    $null = Send-Command 105; $null = Test-Titled $b
    $hashed = { [int64][W]::GetProp($script:main, 'filebox.hashed') }
    $h0 = & $hashed
    Right-Click-Header $l[1] (& $hdrOf 1) 1; $null = Wait-Menu 2000; $picked = Menu-Pick 'SHA-256'
    $want = @{}; foreach ($n in 'b1', 'b2', 'b3') { $want[$n] = Sha-Hex (Join-Path $b "$n.txt") }
    $match = { param($w) $c = Get-OwnCells $l[1] 'SHA-256'; @($w.Keys | Where-Object { $k = $_; @($c.Keys | Where-Object { $_ -like "$k*" -and $c[$_] -eq $w[$k] }).Count -eq 1 }).Count -eq $w.Count }
    $shown = Wait-Until { & $match $want } 8000
    Start-Sleep -Milliseconds 800
    $read = (& $hashed) - $h0; $firstCells = (Get-OwnCells $l[0] 'SHA-256').Count
    $null = Send-Command 105; $toA = Test-Titled $a
    [IO.File]::WriteAllText((Join-Path $b 'b2.txt'), 'new contents of b2, longer')
    $want['b2'] = Sha-Hex (Join-Path $b 'b2.txt')
    $follows = Wait-Until { & $match $want } 8000
    $d += "4b: picked=$picked; b's digests in the second list=$shown; files read $read; SHA-256 cells in the first list $firstCells; first focused=$toA, b2 rewritten -> its cell follows=$follows"
    $ok = $ok -and $picked -and $shown -and $read -eq 3 -and $firstCells -eq 0 -and $toA -and $follows
    # 4c: Esc, the first pane focused now, then the second.
    $far = "ftp://127.0.0.1:$($silent.LocalEndpoint.Port)/"
    foreach ($side in 0, 1) {
      $dir = @($a, $b)[$side]; $n = @(2, 4)[$side]
      if ($side -eq 1) { $null = Send-Command 105; $null = Test-Titled $b }
      $other = (& $rowsOf (1 - $side)) -join ','
      Go-Address $far
      $slow = Wait-Until { (Get-Status) -match 'Esc' -and (& $rowsOf $side).Count -le 1 } 3000
      $null = [W]::PostMessage($l[$side], 0x100, [IntPtr]0x1B, [IntPtr]::Zero)
      $stopped = Wait-Until { (Get-Status) -notmatch 'Loading' -and @((& $rowsOf $side) | Where-Object { $_ -like '*.txt' -or $_ -eq 'other' }).Count -eq $n } 1500
      $same = ((& $rowsOf (1 - $side)) -join ',') -eq $other
      $d += "4c Esc in list $($side + 1): loading=$slow, given up=$stopped ('$(Get-Title $script:main)'), other list unchanged=$same"
      $ok = $ok -and $slow -and $stopped -and $same -and (Test-Titled $dir)
    }
    # A load in the first pane, then the focus moved to the second: Esc in the second list is that pane's and leaves
    # the first pane's load running; back in the first pane, Esc gives it up.
    $null = Send-Command 105; $null = Test-Titled $a
    Go-Address $far
    $slow = Wait-Until { (Get-Status) -match 'Esc' } 3000
    $null = Send-Command 105; $inB = Test-Titled $b
    $null = [W]::PostMessage($l[1], 0x100, [IntPtr]0x1B, [IntPtr]::Zero); Start-Sleep -Milliseconds 800
    $null = Send-Command 105
    $still = Wait-Until { (Get-Status) -match 'Esc' } 1500
    $null = [W]::PostMessage($l[0], 0x100, [IntPtr]0x1B, [IntPtr]::Zero)
    $stopped = Wait-Until { (Get-Status) -notmatch 'Loading' -and @((& $rowsOf 0) | Where-Object { $_ -like '*.txt' }).Count -eq 2 } 1500
    $d += "4c a load in the first pane, Esc in the second list: first still loading=$still (loading=$slow, focus moved=$inB); Esc back in the first list gives it up=$stopped"
    $ok = $ok -and $slow -and $inB -and $still -and $stopped -and (Test-Titled $a)
    # 4c: a suggestion, the second pane focused.
    $null = Send-Command 105; $null = Test-Titled $b
    $other = (& $rowsOf 0) -join ','
    $pop = Type-Address "$b\o" 't'
    $sugg = if ($pop -ne [IntPtr]::Zero) { @(Get-SuggestRows $pop | ForEach-Object { Split-Path $_.Name -Leaf }) -join ',' } else { '' }
    if ($pop -ne [IntPtr]::Zero) { Click-SuggestRow $pop 0 }
    $there = Wait-Until { (Get-Title $script:main) -eq 'other' } 4000
    $same = ((& $rowsOf 0) -join ',') -eq $other
    $d += "4c suggestion [$sugg] clicked -> '$(Get-Title $script:main)', first list unchanged=$same"
    $ok = $ok -and $sugg -eq 'other' -and $there -and $same
    # Verify copies: Copy a1.txt in the first pane, Paste in the second (now on b\other); then Shift+F5 of a2.txt.
    $box = { $script:dlg = [W]::FindOfProcess([uint32]$script:cur.Id, '#32770'); $script:dlg -ne [IntPtr]::Zero -and (Box-Text $script:dlg) -match 'verified' }
    $boxText = { $t = (Box-Text $script:dlg).Trim() -replace '\s+', ' '; $null = [W]::PostMessage($script:dlg, 0x10, [IntPtr]::Zero, [IntPtr]::Zero); $null = Wait-Until { [W]::FindOfProcess([uint32]$script:cur.Id, '#32770') -eq [IntPtr]::Zero } 3000; $t }
    $null = Send-Command 105; $null = Test-Titled $a
    Select-Rows $l[0] @('a1.txt') 'a1.txt'; $null = Send-Command 43; Start-Sleep -Milliseconds 300
    $null = Send-Command 105; $null = Wait-Until { (Get-Title $script:main) -eq 'other' } 2000
    $null = Send-Command 44
    $pasted = Wait-Until $box 15000; $pt = if ($pasted) { & $boxText } else { '' }
    $null = Send-Command 105; $null = Test-Titled $a
    Select-Rows $l[0] @('a2.txt') 'a2.txt'; $null = Send-Command 103
    $synced = Wait-Until $box 15000; $st = if ($synced) { & $boxText } else { '' }
    $made = (Test-Path (Join-Path $b 'other\a1.txt')) -and (Test-Path (Join-Path $b 'other\a2.txt'))
    $d += "Verify copies: Paste -> '$pt'; Shift+F5 -> '$st'; both copies in b\other=$made"
    $ok = $ok -and $pt -match '^1 file verified' -and $st -match '^1 file verified' -and $made
    if ($ok) { @('PASS', ($d -join '; ')) } else { @('FAIL', ($d -join '; ')) }
  } finally { $silent.Stop(); Remove-Fresh; Restore-Clipboard $clip; Remove-Item $a, $b -Recurse -Force -ErrorAction SilentlyContinue }
}

# A Windows text size change (FILEBOX_TEXT_SCALE read from a file, then WM_SETTINGCHANGE) in dual pane: the rows of
# both lists grow to 225 % and come back, the other list's as the focused one's.
Run-Check 'dual-text-size' {
  $a = Join-Path $env:TEMP "filebox-smoke-dual-a-$PID"; $b = Join-Path $env:TEMP "filebox-smoke-dual-b-$PID"
  New-Item -ItemType Directory -Path $a, $b -Force | Out-Null
  [IO.File]::WriteAllText((Join-Path $a 'a.txt'), 'a'); [IO.File]::WriteAllText((Join-Path $b 'b.txt'), 'b')
  $file = Join-Path $env:TEMP "filebox-smoke-textscale-$PID.txt"
  try {
    [IO.File]::WriteAllText($file, '100')
    if (-not (Launch-Dual $a $b -Split -scale "@$file")) { return @('FAIL', 'no main window within 5 s') }
    if (-not (Wait-Until { $l = Get-DualLists; ((Get-AccRows $l[0]) -contains 'a.txt') -and ((Get-AccRows $l[1]) -contains 'b.txt') } 6000)) { return @('FAIL', 'the two lists did not show a and b') }
    $l = Get-DualLists
    $rows = { $r1 = [W]::ItemRect($l[0], 0); $r2 = [W]::ItemRect($l[1], 0); , @(($r1.B - $r1.T), ($r2.B - $r2.T)) }
    $h = [ordered]@{ '100' = & $rows }
    foreach ($scale in '225', '100') {
      [IO.File]::WriteAllText($file, $scale); $null = [W]::SendMessage($script:main, 0x1A, [IntPtr]::Zero, [IntPtr]::Zero); Start-Sleep -Milliseconds 800
      $h["$scale$(if ($h.Contains($scale)) { 'b' })"] = & $rows
    }
    $d = ($h.GetEnumerator() | ForEach-Object { "$($_.Key): first $($_.Value[0]) second $($_.Value[1])" }) -join '; '
    $same = @($h.Values | Where-Object { $_[0] -ne $_[1] }).Count -eq 0
    if ($same -and $h['225'][1] -gt $h['100'][1] -and $h['100b'][1] -eq $h['100'][1]) { @('PASS', $d) } else { @('FAIL', $d) }
  } finally { Remove-Fresh; Remove-Item $a, $b, $file -Recurse -Force -ErrorAction SilentlyContinue }
}

# 4d  Duplicates (87), Disk usage (89) and Rename several (86) with the second pane focused act on its folder (b), and
#     the first list keeps a's rows; Disk usage shows over the second list, not the first. Then Tags across the panes.
Run-Check 'dual-tools' {
  $a = Join-Path $env:TEMP "filebox-smoke-dual-a-$PID"; $b = Join-Path $env:TEMP "filebox-smoke-dual-b-$PID"
  New-Item -ItemType Directory -Path $a, $b -Force | Out-Null
  foreach ($n in 'a1', 'a2') { [IO.File]::WriteAllText((Join-Path $a "$n.txt"), 'same in a') }
  foreach ($n in 'x', 'y') { [IO.File]::WriteAllText((Join-Path $b "$n.txt"), 'same in b') }
  [IO.File]::WriteAllBytes((Join-Path $b 'big.bin'), (New-Object byte[] (300 * 1024)))
  $d = @(); $ok = $true
  try {
    if (-not (Launch-Dual $a $b -Split)) { return @('FAIL', 'no main window within 5 s') }
    $rowsOf = { param($i) $s = Get-DualLists; $r = Get-AccRows $s[$i]; , @($r | Where-Object { $_ -match '\.(txt|bin)$' }) }
    if (-not (Wait-Until { ((& $rowsOf 0) -contains 'a1.txt') -and ((& $rowsOf 1) -contains 'x.txt') } 6000)) { return @('FAIL', 'the two lists did not show a and b') }
    $l = Get-DualLists
    $first = { ((& $rowsOf 0) -join ',') -eq 'a1.txt,a2.txt' }
    $null = Send-Command 105; $inB = Test-Titled $b
    # Duplicates
    $null = Send-Command 87
    $dups = Wait-Until { (Get-Status) -match 'can be freed' -and (Get-Title $script:main) -like 'Duplicates*' } 15000
    $dr = (& $rowsOf 1) -join ','; $df = & $first; $dt = Get-Title $script:main; $ds = Get-Status
    $null = Send-Command 1; $null = Test-Titled $b
    $d += "second focused=$inB; Duplicates: done=$dups, second list [$dr] title '$dt' status '$ds', first list a's=$df"
    $ok = $ok -and $inB -and $dups -and $dr -eq 'x.txt,y.txt' -and $df
    # Disk usage (refused while a folder is loading: Back's listing must be in first; the title changes before it is)
    $null = Wait-Until { (& $rowsOf 1) -contains 'big.bin' } 5000
    $null = Send-Command 89
    $shown = Wait-Until { $u = Get-Usage; $u -ne [IntPtr]::Zero -and [W]::IsWindowVisible($u) -and (Get-UsageItems).Count -ge 1 -and (Get-Status) -notmatch 'Reading' } 8000
    $items = @((Get-UsageItems) | ForEach-Object { ($_.Name -split ',')[0] }) -join ','
    $ur = Get-WinRect (Get-Usage); $r1 = Get-WinRect $l[0]
    $over = (Test-Apart $ur $r1) -and [W]::IsWindowVisible($l[0]) -and (& $first)
    $null = Send-Command 1
    $left = Wait-Until { -not [W]::IsWindowVisible((Get-Usage)) -and ((& $rowsOf 1) -contains 'x.txt') } 5000
    $d += "Disk usage: shown=$shown, items [$items], apart from the first list with a's rows=$over; Back=$left"
    $ok = $ok -and $shown -and $items -match '^big.bin' -and $over -and $left
    # Rename several
    Select-Rows $l[1] @('x.txt', 'y.txt') 'x.txt'
    $null = Send-Command 86
    $script:dlg = [IntPtr]::Zero
    $opened = Wait-Until { $script:dlg = [W]::VisibleOfProcess([uint32]$script:cur.Id, 'FileboxRenameSeveral'); $script:dlg -ne [IntPtr]::Zero } 3000
    if ($opened) {
      $null = [W]::SendText([W]::GetDlgItem($script:dlg, 301), 0x0C, [IntPtr]::Zero, 'r{n}'); Start-Sleep -Milliseconds 300
      $null = [W]::PostMessage($script:dlg, 0x111, [IntPtr]1, [IntPtr]::Zero)
    }
    $renamed = Wait-Until { (Test-Path (Join-Path $b 'r1.txt')) -and (Test-Path (Join-Path $b 'r2.txt')) -and -not (Test-Path (Join-Path $b 'x.txt')) } 5000
    $rr = $null; $null = Wait-Until { $script:rr = (& $rowsOf 1) -join ','; $script:rr -eq 'big.bin,r1.txt,r2.txt' } 3000
    $aSame = (Test-Path (Join-Path $a 'a1.txt')) -and (Test-Path (Join-Path $a 'a2.txt')) -and (& $first)
    $null = Send-Command 63
    $undone = Wait-Until { (Test-Path (Join-Path $b 'x.txt')) -and (Test-Path (Join-Path $b 'y.txt')) } 5000
    $d += "Rename several: opened=$opened, b renamed=$renamed, second list [$($script:rr)], a and its list untouched=$aSame; Ctrl+Z=$undone"
    $ok = $ok -and $opened -and $renamed -and $script:rr -eq 'big.bin,r1.txt,r2.txt' -and $aSame -and $undone
    # Tags (CMD_TAGS 115): the second pane sent to a too and its Tags column on; a tag set on a1.txt in the first pane
    # shows in the second list's a1.txt cell (one store per window, both lists redrawn).
    Go-Address $a
    $both = Wait-Until { ((& $rowsOf 1) -join ',') -eq 'a1.txt,a2.txt' } 5000
    Right-Click-Header $l[1] ([W]::FindWindowEx($l[1], [IntPtr]::Zero, 'SysHeader32', $null)) 0; $null = Wait-Menu 2000; $tp = Menu-Pick 'Tags (filebox)'
    $null = Send-Command 105; Start-Sleep -Milliseconds 300
    Select-Rows $l[0] @('a1.txt') 'a1.txt'
    $topen = (Open-Tags) -ne [IntPtr]::Zero
    $tsaved = $topen -and (Save-Tags 'dualtag' $null)
    $tcell = Wait-Until { @([Msaa]::Rows($l[1]) | Where-Object { $_ -like 'a1.txt |*' -and $_ -match 'Tags \(Filebox\): dualtag' }).Count -eq 1 } 3000
    # F2 in the first pane: the tag follows the new name, in the second list too.
    Select-Rows $l[0] @('a1.txt') 'a1.txt'
    $null = Rename-Focused $l[0] 'a9.txt' 0x0D
    $tren = Wait-Until { @([Msaa]::Rows($l[1]) | Where-Object { $_ -like 'a9.txt |*' -and $_ -match 'Tags \(Filebox\): dualtag' }).Count -eq 1 } 5000
    $d += "Tags: second pane on a=$both, its Tags column picked=$tp; tag set in the first pane (dialog $topen, saved $tsaved) shows in the second list's cell=$tcell; renamed to a9.txt in the first pane -> the second list's cell follows=$tren"
    $ok = $ok -and $both -and $tp -and $tsaved -and $tcell -and $tren
    if ($ok) { @('PASS', ($d -join '; ')) } else { @('FAIL', ($d -join '; ')) }
  } finally { Remove-Fresh; Remove-Item $a, $b -Recurse -Force -ErrorAction SilentlyContinue }
}

if ($Screenshots) {
  $shots = Join-Path (Split-Path $PSScriptRoot -Parent) 'docs\screenshots'
  New-Item -ItemType Directory -Path $shots -Force | Out-Null
  Run-Check 'screenshot-dark' { try { Save-Shot 'dark' 'C:\Windows' 'false' (Join-Path $shots 'dark.png') } finally { Remove-Fresh } }
  Run-Check 'screenshot-light' { try { Save-Shot 'light' 'C:\Windows\Web\Wallpaper\Windows' 'true' (Join-Path $shots 'light.png') } finally { Remove-Fresh } }
  Run-Check 'screenshot-home' { try { Save-Shot 'dark' $null 'false' (Join-Path $shots 'home.png') '1 40 40 1480 1040' } finally { Remove-Fresh } }
}
} finally {
  foreach ($n in $SavedEnv.Keys) {
    if ($null -eq $SavedEnv[$n]) { Remove-Item "Env:$n" -ErrorAction SilentlyContinue } else { Set-Item "Env:$n" $SavedEnv[$n] }
  }
  # Only the scratch paths this script named, never whatever %APPDATA% or %LOCALAPPDATA% hold now.
  foreach ($p in $ScratchAppData, $ScratchLocal, $ScratchInstall) {
    if ($p -like '*filebox-smoke-*') { Remove-Item -LiteralPath $p -Recurse -Force -ErrorAction SilentlyContinue }
    else { Write-Output "not removed (no 'filebox-smoke-' in the path): $p" }
  }
  Remove-Item -LiteralPath "HKCU:\$ScratchReg" -Recurse -Force -ErrorAction SilentlyContinue
  if (-not $TestRootExisted) { Remove-Item 'HKCU:\Software\filebox-test' -Recurse -Force -ErrorAction SilentlyContinue }
}
Write-Output ("{0} FAIL, {1} SKIP" -f $script:fails, $script:skips)
if ($script:fails -or ($NoSkip -and $script:skips)) { exit 1 }
exit 0
