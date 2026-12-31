# The Windows desktop for a Meccha that runs outside Windows (WSL): a line of
# JSON in, a line of JSON out, until nobody asks any more. The questions are
# those of remote.rs; what they mean is told at the trait Desk in lib.rs.
$ErrorActionPreference = 'Stop'
try {
Add-Type -ReferencedAssemblies System.Drawing, System.Web.Extensions, UIAutomationClient, UIAutomationTypes, WindowsBase, System.Core, Microsoft.CSharp -TypeDefinition @'
using System;
using System.Collections;
using System.Collections.Generic;
using System.Diagnostics;
using System.Drawing;
using System.Drawing.Imaging;
using System.IO;
using System.Linq;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
using System.Web.Script.Serialization;
using System.Windows.Automation;
using System.Windows.Automation.Text;
using Json = System.Collections.Generic.Dictionary<string, object>;

public class Refused : Exception { public Refused(string s) : base(s) { } }

public static class Desk {
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
    [StructLayout(LayoutKind.Sequential)] public struct POINT { public int X, Y; }
    [StructLayout(LayoutKind.Sequential)] struct MOUSEINPUT { public int dx, dy; public uint data, flags, time; public IntPtr extra; }
    [StructLayout(LayoutKind.Sequential)] struct KEYBDINPUT { public ushort vk, scan; public uint flags, time; public IntPtr extra; }
    [StructLayout(LayoutKind.Explicit)] struct UNION { [FieldOffset(0)] public MOUSEINPUT mi; [FieldOffset(0)] public KEYBDINPUT ki; }
    [StructLayout(LayoutKind.Sequential)] struct INPUT { public uint type; public UNION u; }
    [StructLayout(LayoutKind.Sequential)] struct CURSORINFO { public int size, flags; public IntPtr cursor; public POINT pos; }
    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)] struct MONITORINFOEX { public int size; public RECT monitor, work; public uint flags; [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 32)] public string device; }
    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)] struct PROCESSENTRY32 { public uint size, usage, pid; public IntPtr heap; public uint module, threads, parent; public int pri; public uint flags; [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 260)] public string file; }
    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)] struct SHELLEXECUTEINFO { public int size; public uint mask; public IntPtr hwnd; public string verb, file, args, dir; public int show; public IntPtr inst, idlist; public string cls; public IntPtr key; public uint hotkey; public IntPtr icon, process; }
    delegate bool EnumProc(IntPtr w, IntPtr p);
    delegate bool MonitorProc(IntPtr m, IntPtr dc, IntPtr r, IntPtr p);
    const string U = "user32.dll", K = "kernel32.dll";
    [DllImport(U)] static extern bool EnumWindows(EnumProc f, IntPtr p);
    [DllImport(U)] static extern bool EnumChildWindows(IntPtr w, EnumProc f, IntPtr p);
    [DllImport(U)] static extern bool IsWindowVisible(IntPtr w);
    [DllImport(U)] static extern bool IsWindow(IntPtr w);
    [DllImport(U)] static extern bool IsIconic(IntPtr w);
    [DllImport(U)] static extern bool IsZoomed(IntPtr w);
    [DllImport(U)] static extern bool IsHungAppWindow(IntPtr w);
    [DllImport(U)] static extern bool GetWindowRect(IntPtr w, out RECT r);
    [DllImport(U)] static extern int GetWindowLong(IntPtr w, int i);
    [DllImport(U, CharSet = CharSet.Unicode)] static extern int GetWindowText(IntPtr w, StringBuilder s, int n);
    [DllImport(U, CharSet = CharSet.Unicode)] static extern int GetClassName(IntPtr w, StringBuilder s, int n);
    [DllImport(U)] static extern uint GetWindowThreadProcessId(IntPtr w, out uint pid);
    [DllImport(U)] static extern IntPtr GetForegroundWindow();
    [DllImport(U)] static extern bool SetForegroundWindow(IntPtr w);
    [DllImport(U)] static extern bool BringWindowToTop(IntPtr w);
    [DllImport(U)] static extern bool ShowWindow(IntPtr w, int c);
    [DllImport(U)] static extern bool ShowWindowAsync(IntPtr w, int c);
    [DllImport(U)] static extern bool SetWindowPos(IntPtr w, IntPtr after, int x, int y, int cx, int cy, uint f);
    [DllImport(U)] static extern bool PostMessage(IntPtr w, uint m, IntPtr a, IntPtr b);
    [DllImport(U)] static extern bool AttachThreadInput(uint a, uint b, bool on);
    [DllImport(U)] static extern bool PrintWindow(IntPtr w, IntPtr dc, uint f);
    [DllImport(U)] static extern IntPtr WindowFromPoint(POINT p);
    [DllImport(U)] static extern IntPtr GetAncestor(IntPtr w, uint f);
    [DllImport(U, CharSet = CharSet.Unicode)] static extern IntPtr FindWindowEx(IntPtr parent, IntPtr after, string cls, string title);
    [DllImport(U)] static extern uint SendInput(uint n, INPUT[] i, int size);
    [DllImport(U)] static extern bool GetCursorInfo(ref CURSORINFO c);
    [DllImport(U)] static extern bool GetCursorPos(out POINT p);
    [DllImport(U)] static extern bool SetCursorPos(int x, int y);
    [DllImport(U)] static extern short GetAsyncKeyState(int vk);
    [DllImport(U)] static extern int GetSystemMetrics(int i);
    [DllImport(U)] static extern IntPtr GetKeyboardLayout(uint thread);
    [DllImport(U, CharSet = CharSet.Unicode)] static extern short VkKeyScanEx(char c, IntPtr layout);
    [DllImport(U)] static extern uint MapVirtualKeyEx(uint c, uint t, IntPtr layout);
    [DllImport(U)] static extern bool EnumDisplayMonitors(IntPtr dc, IntPtr r, MonitorProc f, IntPtr p);
    [DllImport(U, CharSet = CharSet.Unicode)] static extern bool GetMonitorInfo(IntPtr m, ref MONITORINFOEX i);
    [DllImport(U)] static extern IntPtr SetThreadDpiAwarenessContext(IntPtr c);
    [DllImport(U)] static extern bool OpenClipboard(IntPtr w);
    [DllImport(U)] static extern bool CloseClipboard();
    [DllImport(U)] static extern bool EmptyClipboard();
    [DllImport(U)] static extern IntPtr GetClipboardData(uint f);
    [DllImport(U)] static extern IntPtr SetClipboardData(uint f, IntPtr h);
    [DllImport(U)] static extern bool IsClipboardFormatAvailable(uint f);
    [DllImport(U, CharSet = CharSet.Unicode)] static extern uint RegisterClipboardFormat(string s);
    [DllImport(U, SetLastError = true)] static extern IntPtr OpenInputDesktop(uint f, bool inherit, uint access);
    [DllImport(U)] static extern bool CloseDesktop(IntPtr d);
    [DllImport(U, CharSet = CharSet.Unicode)] static extern bool GetUserObjectInformation(IntPtr h, int i, StringBuilder s, int n, IntPtr need);
    [DllImport("shcore.dll")] static extern int GetDpiForMonitor(IntPtr m, int t, out uint x, out uint y);
    [DllImport("dwmapi.dll")] static extern int DwmGetWindowAttribute(IntPtr w, int a, out RECT r, int n);
    [DllImport("dwmapi.dll")] static extern int DwmGetWindowAttribute(IntPtr w, int a, out int r, int n);
    [DllImport(K)] static extern uint GetCurrentThreadId();
    [DllImport(K)] static extern IntPtr GetConsoleWindow();
    [DllImport(K)] static extern IntPtr OpenProcess(uint a, bool i, uint pid);
    [DllImport(K)] static extern bool CloseHandle(IntPtr h);
    [DllImport(K, CharSet = CharSet.Unicode)] static extern bool QueryFullProcessImageName(IntPtr p, uint f, StringBuilder s, ref uint n);
    [DllImport(K)] static extern bool GetProcessTimes(IntPtr p, out long a, out long b, out long c, out long d);
    [DllImport(K)] static extern IntPtr CreateToolhelp32Snapshot(uint f, uint pid);
    [DllImport(K, CharSet = CharSet.Unicode)] static extern bool Process32FirstW(IntPtr s, ref PROCESSENTRY32 e);
    [DllImport(K, CharSet = CharSet.Unicode)] static extern bool Process32NextW(IntPtr s, ref PROCESSENTRY32 e);
    [DllImport(K)] static extern IntPtr GlobalLock(IntPtr h);
    [DllImport(K)] static extern bool GlobalUnlock(IntPtr h);
    [DllImport(K)] static extern IntPtr GlobalAlloc(uint f, UIntPtr n);
    [DllImport("advapi32.dll")] static extern bool OpenProcessToken(IntPtr p, uint a, out IntPtr t);
    [DllImport("advapi32.dll")] static extern bool GetTokenInformation(IntPtr t, int c, out int v, int n, out int need);
    [DllImport("shell32.dll", CharSet = CharSet.Unicode, SetLastError = true)] static extern bool ShellExecuteEx(ref SHELLEXECUTEINFO i);

    class Program { public string Name, File; public bool Raised; }
    static Dictionary<uint, Program> programs = new Dictionary<uint, Program>();
    static Dictionary<string, AutomationElement> els = new Dictionary<string, AutomationElement>();
    static List<Json> held = new List<Json>();
    static HashSet<long> woken = new HashSet<long>();
    static CacheRequest whole, one;
    static bool raised;
    static List<uint> own;

    static Json Of(params object[] kv) { var d = new Json(); for (int i = 0; i < kv.Length; i += 2) d[(string)kv[i]] = kv[i + 1]; return d; }
    static Json Rect(int x, int y, int w, int h) { return Of("x", x, "y", y, "w", w, "h", h); }
    static int I(object o) { return Convert.ToInt32(o); }
    static long L(object o) { return Convert.ToInt64(o); }
    static string Text(IntPtr w) { var s = new StringBuilder(512); GetWindowText(w, s, 512); return s.ToString(); }
    static string Class(IntPtr w) { var s = new StringBuilder(256); GetClassName(w, s, 256); return s.ToString(); }
    static string Squash(string s) { return string.Join(" ", s.Split((char[])null, StringSplitOptions.RemoveEmptyEntries)); }

    static string PathOf(uint pid) {
        var h = OpenProcess(0x1000, false, pid);
        if (h == IntPtr.Zero) return "";
        var s = new StringBuilder(1024); uint n = 1024;
        var ok = QueryFullProcessImageName(h, 0, s, ref n); CloseHandle(h);
        return ok ? s.ToString() : "";
    }

    static bool Raised(uint pid) {
        var h = OpenProcess(0x1000, false, pid);
        if (h == IntPtr.Zero) return pid > 4;
        IntPtr t; int v = 0, n;
        var ok = OpenProcessToken(h, 8, out t);
        if (ok) { GetTokenInformation(t, 20, out v, 4, out n); CloseHandle(t); }
        CloseHandle(h);
        return !ok || v != 0;
    }

    static Program Known(uint pid) {
        Program p;
        if (programs.TryGetValue(pid, out p)) return p;
        var path = PathOf(pid);
        p = new Program { File = path == "" ? "" : Path.GetFileNameWithoutExtension(path), Raised = !raised && Raised(pid) };
        p.Name = p.File;
        try { var d = FileVersionInfo.GetVersionInfo(path).FileDescription; if (!string.IsNullOrWhiteSpace(d) && d.Length < 60) p.Name = Squash(d); } catch { }
        programs[pid] = p;
        return p;
    }

    static RECT Frame(IntPtr w) {
        RECT r;
        if (DwmGetWindowAttribute(w, 9, out r, 16) != 0 || r.R <= r.L) GetWindowRect(w, out r);
        return r;
    }

    static object Windows() {
        var all = new List<IntPtr>(); var res = new List<object>(); var front = GetForegroundWindow();
        EnumWindows((w, p) => { all.Add(w); return true; }, IntPtr.Zero);
        foreach (var w in all) {
            int cloaked;
            if (!IsWindowVisible(w) || DwmGetWindowAttribute(w, 14, out cloaked, 4) == 0 && cloaked != 0) continue;
            var c = Class(w); var min = IsIconic(w); var r = Frame(w); var title = Text(w);
            var shell = c == "Progman" || c == "WorkerW" || c == "Shell_TrayWnd" || c == "Shell_SecondaryTrayWnd";
            if ((r.R <= r.L || r.B <= r.T) && !min || c == "tooltips_class32" || c == "IME" || c == "MSCTFIME UI" || c == "SysShadow") continue;
            int ex = GetWindowLong(w, -20), style = GetWindowLong(w, -16);
            if ((ex & 0x20) != 0 && !shell && c != "#32768") continue;
            var listed = (ex & 0x40000) != 0 || (ex & 0x80) == 0 && (ex & 0x08000000) == 0;
            var popup = c == "#32768" || !shell && w != front && (c == "ComboLBox" || title == "" && !listed);
            if (title == "" && !listed && !popup && !shell && w != front) continue;
            if (shell) title = c.StartsWith("Shell") ? "Taskbar" : "Desktop";
            uint pid; GetWindowThreadProcessId(w, out pid);
            var q = Known(pid);
            if (q.File.Equals("ApplicationFrameHost", StringComparison.OrdinalIgnoreCase)) {
                uint inner = 0, outer = pid;
                EnumChildWindows(w, (k, p) => { uint i; GetWindowThreadProcessId(k, out i); if (i != outer && i != 0) { inner = i; return false; } return true; }, IntPtr.Zero);
                if (inner != 0) {
                    pid = inner; q = Known(inner);
                    if (q.Name == q.File && title != "") q = new Program { Name = title.Substring(title.LastIndexOf(" - ") < 0 ? 0 : title.LastIndexOf(" - ") + 3), File = q.File, Raised = q.Raised };
                }
            }
            res.Add(Of("id", w.ToInt64(), "title", title, "program", q.Name, "file", q.File, "pid", pid, "rect", Rect(r.L, r.T, r.R - r.L, r.B - r.T), "minimised", min, "maximised", IsZoomed(w), "front", w == front, "blocked", (style & 0x08000000) != 0, "popup", popup, "shell", shell, "raised", q.Raised));
        }
        return res;
    }

    static object Screens() {
        var res = new List<Json>();
        EnumDisplayMonitors(IntPtr.Zero, IntPtr.Zero, (m, dc, r, p) => {
            var i = new MONITORINFOEX(); i.size = Marshal.SizeOf(i);
            if (GetMonitorInfo(m, ref i)) {
                uint x = 96, y = 96; try { GetDpiForMonitor(m, 0, out x, out y); } catch { }
                res.Add(Of("name", i.device, "rect", Rect(i.monitor.L, i.monitor.T, i.monitor.R - i.monitor.L, i.monitor.B - i.monitor.T), "scale", x / 96.0, "main", (i.flags & 1) == 1));
            }
            return true;
        }, IntPtr.Zero);
        if (res.Count == 0) throw new Refused("Windows shows no screen here: no one is signed in at the desktop");
        return res.OrderBy(s => (bool)s["main"] ? 0 : 1).ToList();
    }

    // ── Controls ────────────────────────────────────────────────────────

    static readonly Dictionary<int, string> roles = new Dictionary<int, string> {
        {0,"button"},{1,"calendar"},{2,"checkbox"},{3,"combo box"},{4,"text box"},{5,"link"},{6,"image"},{7,"list item"},{8,"list"},{9,"menu"},{10,"menu bar"},{11,"menu item"},{12,"progress bar"},{13,"radio button"},{14,"scroll bar"},{15,"slider"},{16,"spinner"},{17,"status bar"},{18,"tab list"},{19,"tab"},{20,"text"},{21,"tool bar"},{22,"tooltip"},{23,"tree"},{24,"tree item"},{26,"group"},{27,"thumb"},{28,"table"},{29,"row"},{30,"document"},{31,"split button"},{32,"window"},{33,"pane"},{34,"header"},{35,"column header"},{36,"table"},{37,"title bar"},{38,"separator"},{40,"tool bar"} };

    static readonly AutomationProperty[] props = {
        AutomationElement.RuntimeIdProperty, AutomationElement.NativeWindowHandleProperty, AutomationElement.BoundingRectangleProperty, AutomationElement.ControlTypeProperty, AutomationElement.NameProperty, AutomationElement.AutomationIdProperty, AutomationElement.HelpTextProperty,
        AutomationElement.AcceleratorKeyProperty, AutomationElement.HasKeyboardFocusProperty, AutomationElement.IsEnabledProperty, AutomationElement.IsPasswordProperty, AutomationElement.IsOffscreenProperty,
        ValuePattern.ValueProperty, ValuePattern.IsReadOnlyProperty, RangeValuePattern.ValueProperty, RangeValuePattern.MinimumProperty, RangeValuePattern.MaximumProperty, TogglePattern.ToggleStateProperty, SelectionItemPattern.IsSelectedProperty,
        ExpandCollapsePattern.ExpandCollapseStateProperty, AutomationElement.IsInvokePatternAvailableProperty, AutomationElement.IsScrollItemPatternAvailableProperty, AutomationElement.IsGridItemPatternAvailableProperty, AutomationElement.IsTextPatternAvailableProperty };

    static CacheRequest Cache(TreeScope scope) {
        var r = new CacheRequest(); foreach (var p in props) r.Add(p);
        r.TreeScope = scope; r.TreeFilter = Automation.ControlViewCondition; r.AutomationElementMode = AutomationElementMode.Full;
        return r;
    }

    static object Got(AutomationElement e, AutomationProperty p) {
        try { var v = e.GetCachedPropertyValue(p, true); return v == AutomationElement.NotSupported ? null : v; } catch { return null; }
    }

    static string Id(AutomationElement e) { var v = Got(e, AutomationElement.RuntimeIdProperty) as int[]; return v == null ? null : string.Join(".", v); }

    static string Words(AutomationElement e) {
        try { return ((TextPattern)e.GetCurrentPattern(TextPattern.Pattern)).DocumentRange.GetText(100001); } catch { return null; }
    }

    static Json Node(AutomationElement e, string id, int depth) {
        var ct = Got(e, AutomationElement.ControlTypeProperty) as ControlType;
        string role; if (ct == null || !roles.TryGetValue(ct.Id - 50000, out role)) role = "custom";
        var can = new List<string>(); var n = Of("id", id, "depth", depth, "name", (Got(e, AutomationElement.NameProperty) as string) ?? "");
        var r = Got(e, AutomationElement.BoundingRectangleProperty);
        var b = r is System.Windows.Rect ? (System.Windows.Rect)r : System.Windows.Rect.Empty;
        n["rect"] = b.IsEmpty || double.IsInfinity(b.Width) ? Rect(0, 0, 0, 0) : Rect((int)b.X, (int)b.Y, (int)b.Width, (int)b.Height);
        n["focused"] = object.Equals(Got(e, AutomationElement.HasKeyboardFocusProperty), true);
        n["disabled"] = object.Equals(Got(e, AutomationElement.IsEnabledProperty), false);
        var secret = object.Equals(Got(e, AutomationElement.IsPasswordProperty), true); n["secret"] = secret;
        n["away"] = object.Equals(Got(e, AutomationElement.IsOffscreenProperty), true);
        n["own"] = (Got(e, AutomationElement.AutomationIdProperty) as string) ?? ""; n["help"] = (Got(e, AutomationElement.HelpTextProperty) as string) ?? ""; n["keys"] = (Got(e, AutomationElement.AcceleratorKeyProperty) as string) ?? "";
        var value = Got(e, ValuePattern.ValueProperty) as string; var ro = Got(e, ValuePattern.IsReadOnlyProperty);
        if (value != null || ro != null) {
            n["fixed"] = object.Equals(ro, true); if (!object.Equals(ro, true)) can.Add("set");
            if (value != null) n["value"] = secret && value != "" ? "*" : value;
        }
        var range = Got(e, RangeValuePattern.ValueProperty);
        if (range is double) {
            if (string.IsNullOrEmpty(value)) n["value"] = ((double)range).ToString("0.###", System.Globalization.CultureInfo.InvariantCulture);
            object lo = Got(e, RangeValuePattern.MinimumProperty), hi = Got(e, RangeValuePattern.MaximumProperty);
            if (lo is double && hi is double && !double.IsInfinity((double)lo) && !double.IsInfinity((double)hi)) n["range"] = new[] { lo, hi };
            if ((role == "slider" || role == "spinner") && !can.Contains("set")) can.Add("set");
        }
        if (object.Equals(Got(e, AutomationElement.IsInvokePatternAvailableProperty), true)) can.Add("press");
        var t = Got(e, TogglePattern.ToggleStateProperty);
        if (t is ToggleState) { can.Add("toggle"); n["checked"] = (ToggleState)t == ToggleState.On; n["mixed"] = (ToggleState)t == ToggleState.Indeterminate; if (role == "button") role = "toggle button"; }
        var s = Got(e, SelectionItemPattern.IsSelectedProperty);
        if (s is bool) { can.Add("select"); n[role == "radio button" ? "checked" : "selected"] = s; }
        var x = Got(e, ExpandCollapsePattern.ExpandCollapseStateProperty);
        if (x is ExpandCollapseState && (ExpandCollapseState)x != ExpandCollapseState.LeafNode) { can.Add("open"); n["open"] = (ExpandCollapseState)x != ExpandCollapseState.Collapsed; }
        if (object.Equals(Got(e, AutomationElement.IsScrollItemPatternAvailableProperty), true)) can.Add("show");
        if (role == "row" && object.Equals(Got(e, AutomationElement.IsGridItemPatternAvailableProperty), true)) role = "cell";
        n["role"] = role; n["can"] = can;
        if (role == "document" && !secret && !n.ContainsKey("value")) { var w = Words(e); if (w != null) n["value"] = w; }
        return n;
    }

    // Below an open drop-down list the system names the whole desktop, and in
    // it this window once more: what belongs to other windows is left out.
    static bool Foreign(AutomationElement e) {
        var v = Got(e, AutomationElement.NativeWindowHandleProperty);
        var w = v is int ? new IntPtr((int)v) : IntPtr.Zero;
        if (w == IntPtr.Zero || w == top || GetAncestor(w, 2) == top || GetAncestor(w, 3) == GetAncestor(top, 3)) return false;
        return !(Pid(w) == Pid(top) && (Class(w) == "ComboLBox" || Class(w) == "#32768"));
    }

    static IntPtr top;
    static uint Pid(IntPtr w) { uint p; GetWindowThreadProcessId(w, out p); return p; }

    // Whether a drop-down list of the old kind is open in this window's program.
    static bool Dropped(IntPtr w) {
        for (var l = FindWindowEx(IntPtr.Zero, IntPtr.Zero, "ComboLBox", null); l != IntPtr.Zero; l = FindWindowEx(IntPtr.Zero, l, "ComboLBox", null)) if (IsWindowVisible(l) && Pid(l) == Pid(w)) return true;
        return false;
    }

    static readonly HashSet<string> seen = new HashSet<string>();

    static void Collect(AutomationElement e, int depth, int most, List<object> res, ref bool cut) {
        if (res.Count >= most) { cut = true; return; }
        var id = Id(e) ?? "at." + res.Count; els[id] = e;
        var n = Node(e, id, depth); res.Add(n);
        if ((string)n["role"] == "scroll bar" || (string)n["role"] == "title bar") return;
        AutomationElementCollection kids; try { kids = e.CachedChildren; } catch { return; }
        foreach (AutomationElement k in kids) if (!Foreign(k)) Collect(k, depth + 1, most, res, ref cut);
    }

    // Piece by piece, for as long as there is time.
    static void Pieces(AutomationElement e, int depth, int most, List<object> res, Stopwatch t, ref bool cut) {
        if (res.Count >= most || t.ElapsedMilliseconds > 2500) { cut = true; return; }
        var id = Id(e) ?? "at." + res.Count; els[id] = e; res.Add(Node(e, id, depth));
        AutomationElementCollection kids; try { using (one.Activate()) kids = e.FindAll(TreeScope.Children, Automation.ControlViewCondition); } catch { return; }
        foreach (AutomationElement k in kids) if (!Foreign(k) && (Id(k) == null || seen.Add(Id(k)))) Pieces(k, depth + 1, most, res, t, ref cut);
    }

    static object Tree(long window, int most) {
        var w = new IntPtr(window);
        if (IsHungAppWindow(w)) throw new Refused("this program does not answer just now: wait, or close it");
        if (els.Count > 60000) els.Clear();
        var browser = Class(w).StartsWith("Chrome_WidgetWin") && !woken.Contains(window);
        for (int i = 0; ; i++) {
            var res = new List<object>(); var cut = false; top = w; seen.Clear();
            try { if (Dropped(w)) throw new InvalidOperationException(); AutomationElement root; using (whole.Activate()) root = AutomationElement.FromHandle(w); Collect(root, 0, most, res, ref cut); }
            catch (Refused) { throw; }
            catch (Exception) {
                res.Clear(); AutomationElement root;
                try { using (one.Activate()) root = AutomationElement.FromHandle(w); } catch (Exception e) { throw new Refused("the window does not say what is in it: " + e.Message); }
                seen.Add(Id(root) ?? "");
                Pieces(root, 0, most, res, Stopwatch.StartNew(), ref cut);
            }
            if (!browser || i >= 5 || res.Count > 25 && res.Any(n => (string)((Json)n)["role"] == "document")) { if (browser) woken.Add(window); return Of("nodes", res, "cut", cut); }
            Thread.Sleep(180);
        }
    }

    static object One(string id) {
        AutomationElement e;
        if (!els.TryGetValue(id, out e)) return null;
        try { return Node(e.GetUpdatedCache(one), id, 0); } catch { return null; }
    }

    // What lies at a place of a window that nothing covers there.
    static object Under(long window, int x, int y, string until) {
        var p = new POINT(); p.X = x; p.Y = y;
        if (GetAncestor(WindowFromPoint(p), 2).ToInt64() != window) return null;
        try {
            AutomationElement e; using (one.Activate()) e = AutomationElement.FromPoint(new System.Windows.Point(x, y));
            var all = new List<object>();
            for (int i = 0; i < 24 && e != null; i++) {
                var id = Id(e); if (id == null) break;
                els[id] = e; all.Add(Node(e, id, 0));
                if (id == until || (Got(e, AutomationElement.NativeWindowHandleProperty) as int?) == window) break;
                e = TreeWalker.ControlViewWalker.GetParent(e, one);
            }
            return all;
        } catch { return null; }
    }

    static object Focus() {
        Json n = null;
        try { AutomationElement e; using (one.Activate()) e = AutomationElement.FocusedElement; if (e != null) { var id = Id(e) ?? "focus"; els[id] = e; n = Node(e, id, 0); } } catch { }
        return Of("window", GetForegroundWindow().ToInt64(), "node", n, "secret", false);
    }

    [StructLayout(LayoutKind.Sequential)] struct LASTINPUT { public uint size, time; }
    [DllImport("user32.dll")] static extern bool GetLastInputInfo(ref LASTINPUT l);
    [DllImport("user32.dll")] static extern int GetDlgCtrlID(IntPtr w);
    [DllImport("user32.dll", EntryPoint = "GetParent")] static extern IntPtr ParentOf(IntPtr w);
    [DllImport("user32.dll", EntryPoint = "SendMessageTimeoutW", CharSet = CharSet.Unicode)] static extern IntPtr Ask(IntPtr w, uint m, IntPtr a, string b, uint how, uint ms, out IntPtr res);
    [DllImport("user32.dll", EntryPoint = "SendMessageTimeoutW", CharSet = CharSet.Unicode)] static extern IntPtr Ask(IntPtr w, uint m, IntPtr a, IntPtr b, uint how, uint ms, out IntPtr res);

    class Mine { public long at; public bool down, seen; }
    static Dictionary<int, Mine> mine = new Dictionary<int, Mine>();
    static Stopwatch clock = Stopwatch.StartNew();

    // Which keys are Meccha's own from now on, the left one where a code stands for either.
    static void Note(INPUT[] all) {
        foreach (var i in all) {
            if (i.type != 1 || i.u.ki.vk == 0) continue;
            int vk = i.u.ki.vk; vk = vk == 0x10 ? 0xa0 : vk == 0x11 ? 0xa2 : vk == 0x12 ? 0xa4 : vk;
            var down = (i.u.ki.flags & 2) == 0;
            mine[vk] = new Mine { at = clock.ElapsedMilliseconds, down = down };
            if (vk == 0xa5) mine[0xa2] = new Mine { at = clock.ElapsedMilliseconds, down = down };
        }
    }

    // As keys.rs has it: a key is down that is not Meccha's, or one that it holds is up.
    static bool Pressed() {
        long now = clock.ElapsedMilliseconds; Mine k;
        foreach (var m in mine) { if (!m.Value.down) continue; if (GetAsyncKeyState(m.Key) < 0) m.Value.seen = true; else if (m.Value.seen && now - m.Value.at >= 100) return true; }
        for (int vk = 8; vk < 0xff; vk++) {
            if (vk >= 0x10 && vk <= 0x12 || vk >= 0x14 && vk <= 0x1a || vk >= 0x1c && vk <= 0x1f || vk == 0x90 || vk == 0x91 || vk == 0xe5 || vk == 0xe7) continue;
            if (GetAsyncKeyState(vk) < 0 && !(mine.TryGetValue(vk, out k) && (k.down || now - k.at < 100))) return true;
        }
        return false;
    }

    static object Person() {
        var l = new LASTINPUT(); l.size = 8; Func<int, bool> on = k => GetAsyncKeyState(k) < 0;
        object idle = null; if (GetLastInputInfo(ref l)) idle = (long)unchecked((uint)Environment.TickCount - l.time);
        return Of("window", GetForegroundWindow().ToInt64(), "idle", idle, "stop", on(0x1b) && on(0x11) && on(0x12) && on(0x10), "key", Pressed());
    }

    // What an old list or combo box does not tell its program by itself.
    static void Tell(IntPtr w) { IntPtr r; Ask(ParentOf(w), 0x111, new IntPtr((GetDlgCtrlID(w) & 0xffff) | 1 << 16), w, 2, 1000, out r); }

    static bool Choose(AutomationElement e, string text) {
        var w = new IntPtr(e.Current.NativeWindowHandle); IntPtr at, r;
        if (w == IntPtr.Zero || e.Current.ClassName.IndexOf("combobox", StringComparison.OrdinalIgnoreCase) < 0) return false;
        if (Ask(w, 0x158, new IntPtr(-1), text, 2, 1000, out at) == IntPtr.Zero || (int)at.ToInt64() < 0) return false;
        Ask(w, 0x14e, at, IntPtr.Zero, 2, 1000, out r); Tell(w); return true;
    }

    static void Chosen(AutomationElement e) {
        for (int i = 0; i < 4 && e != null; i++) {
            e = TreeWalker.ControlViewWalker.GetParent(e); if (e == null) return;
            var w = new IntPtr(e.Current.NativeWindowHandle);
            if (w != IntPtr.Zero) { if (e.Current.ClassName.IndexOf("listbox", StringComparison.OrdinalIgnoreCase) >= 0) Tell(w); return; }
        }
    }

    static bool Scroll(AutomationElement e, int down, int right) {
        for (int i = 0; i < 30 && e != null; i++, e = TreeWalker.ControlViewWalker.GetParent(e)) {
            object p; if (!e.TryGetCurrentPattern(ScrollPattern.Pattern, out p)) continue;
            var s = (ScrollPattern)p; if (!(down != 0 && s.Current.VerticallyScrollable || right != 0 && s.Current.HorizontallyScrollable)) continue;
            Func<int, ScrollAmount> by = n => n > 0 ? ScrollAmount.SmallIncrement : n < 0 ? ScrollAmount.SmallDecrement : ScrollAmount.NoAmount;
            for (int n = 0; n < 3 * Math.Max(Math.Abs(down), Math.Abs(right)); n++) s.Scroll(by(right), by(down));
            return true;
        }
        return false;
    }

    static bool Act(string id, object act) {
        AutomationElement e;
        if (!els.TryGetValue(id, out e)) return false;
        var d = act as Json; var what = d == null ? (string)act : d.Keys.First();
        try {
            object p;
            switch (what) {
                case "press": if (!e.TryGetCurrentPattern(InvokePattern.Pattern, out p)) return false; ((InvokePattern)p).Invoke(); return true;
                case "toggle": if (!e.TryGetCurrentPattern(TogglePattern.Pattern, out p)) return false; ((TogglePattern)p).Toggle(); return true;
                case "select": if (!e.TryGetCurrentPattern(SelectionItemPattern.Pattern, out p)) return false; ((SelectionItemPattern)p).Select(); if (e.Current.FrameworkId == "Win32" || e.Current.FrameworkId == "WinForm") Chosen(e); return true;
                case "scroll": var by = (Json)d["scroll"]; return Scroll(e, I(by["down"]), I(by["right"]));
                case "open": if (!e.TryGetCurrentPattern(ExpandCollapsePattern.Pattern, out p)) return false; if ((bool)d["open"]) ((ExpandCollapsePattern)p).Expand(); else ((ExpandCollapsePattern)p).Collapse(); return true;
                case "show": if (!e.TryGetCurrentPattern(ScrollItemPattern.Pattern, out p)) return false; ((ScrollItemPattern)p).ScrollIntoView(); return true;
                case "focus": e.SetFocus(); return true;
                case "mark": if (!e.TryGetCurrentPattern(TextPattern.Pattern, out p)) return false; ((TextPattern)p).DocumentRange.Select(); return true;
                case "write":
                    object into;
                    if (!e.TryGetCurrentPattern(TextPattern.Pattern, out p) || !e.TryGetCurrentPattern(ValuePattern.Pattern, out into)) return false;
                    var marked = ((TextPattern)p).GetSelection();
                    if (marked.Length == 0 || marked[0].GetText(-1) == "") return false;
                    var before = ((TextPattern)p).DocumentRange; var after = before.Clone();
                    before.MoveEndpointByRange(TextPatternRangeEndpoint.End, marked[0], TextPatternRangeEndpoint.Start);
                    after.MoveEndpointByRange(TextPatternRangeEndpoint.Start, marked[0], TextPatternRangeEndpoint.End);
                    ((ValuePattern)into).SetValue(before.GetText(-1) + (string)d["write"] + after.GetText(-1)); return true;
                case "set":
                    var text = (string)d["set"]; double v; if (Choose(e, text)) return true;
                    if (e.TryGetCurrentPattern(ValuePattern.Pattern, out p)) { try { ((ValuePattern)p).SetValue(text); return true; } catch { } }
                    if (e.Current.ControlType == ControlType.ComboBox) foreach (AutomationElement o in e.FindAll(TreeScope.Descendants, new PropertyCondition(AutomationElement.NameProperty, text)))
                        if (o.TryGetCurrentPattern(SelectionItemPattern.Pattern, out p)) { ((SelectionItemPattern)p).Select(); return true; }
                    if (e.TryGetCurrentPattern(RangeValuePattern.Pattern, out p) && double.TryParse(text, System.Globalization.NumberStyles.Any, System.Globalization.CultureInfo.InvariantCulture, out v)) { ((RangeValuePattern)p).SetValue(v); return true; }
                    return false;
            }
        }
        // It opened a dialog and answers only when that is closed.
        catch (TimeoutException) { return true; }
        catch (COMException x) { return (uint)x.ErrorCode == 0x80131505 || (uint)x.ErrorCode == 0x80010105; }
        catch { }
        return false;
    }

    // ── Pictures ────────────────────────────────────────────────────────

    static Bitmap Shot(Json a) {
        var b = new Bitmap(Math.Max(1, I(a["w"])), Math.Max(1, I(a["h"])), PixelFormat.Format24bppRgb);
        using (var g = Graphics.FromImage(b)) g.CopyFromScreen(I(a["x"]), I(a["y"]), 0, 0, b.Size, CopyPixelOperation.SourceCopy);
        return b;
    }

    static string Png(Bitmap b) { using (b) using (var m = new MemoryStream()) { b.Save(m, ImageFormat.Png); return Convert.ToBase64String(m.ToArray()); } }

    static object Portrait(long id) {
        var w = new IntPtr(id); RECT r;
        if (IsHungAppWindow(w) || IsIconic(w) || !GetWindowRect(w, out r) || r.R <= r.L || r.B <= r.T) return null;
        var f = Frame(w);
        using (var b = new Bitmap(r.R - r.L, r.B - r.T, PixelFormat.Format24bppRgb)) {
            bool ok; using (var g = Graphics.FromImage(b)) { var dc = g.GetHdc(); ok = PrintWindow(w, dc, 2); g.ReleaseHdc(dc); }
            if (!ok) return null;
            var cut = Rectangle.Intersect(new Rectangle(0, 0, b.Width, b.Height), new Rectangle(f.L - r.L, f.T - r.T, f.R - f.L, f.B - f.T));
            return Png(b.Clone(cut, b.PixelFormat));
        }
    }

    // As Picture::coarse.
    static object Glimpse(Json a) {
        int w = I(a["w"]), h = I(a["h"]); const int C = 48;
        if (w <= 0 || h <= 0) return new int[0];
        var res = new int[C * C];
        using (var b = Shot(a)) {
            var d = b.LockBits(new Rectangle(0, 0, w, h), ImageLockMode.ReadOnly, PixelFormat.Format24bppRgb);
            var p = new byte[d.Stride * h]; Marshal.Copy(d.Scan0, p, 0, p.Length); b.UnlockBits(d);
            for (int cy = 0; cy < C; cy++) for (int cx = 0; cx < C; cx++) {
                int y0 = cy * h / C, y1 = Math.Min(h, Math.Max((cy + 1) * h / C, y0 + 1)), x0 = cx * w / C, x1 = Math.Min(w, Math.Max((cx + 1) * w / C, x0 + 1));
                long sum = 0, n = 0;
                for (int y = y0; y < y1; y += 2) for (int x = x0, i = y * d.Stride + x0 * 3; x < x1; x++, i += 3) { sum += (p[i + 2] * 2 + p[i + 1] * 5 + p[i]) >> 3; n++; }
                res[cy * C + cx] = (int)(sum / Math.Max(1, n));
            }
        }
        return res;
    }

    // ── Hands ───────────────────────────────────────────────────────────

    static readonly Dictionary<string, int> names = new Dictionary<string, int> {
        {"ctrl",0xa2},{"rightctrl",0x1a3},{"shift",0xa0},{"rightshift",0xa1},{"alt",0xa4},{"altgr",0x1a5},{"win",0x15b},{"enter",0x0d},{"tab",9},{"esc",0x1b},{"backspace",8},{"delete",0x12e},{"insert",0x12d},{"home",0x124},{"end",0x123},{"pageup",0x121},{"pagedown",0x122},{"up",0x126},{"down",0x128},{"left",0x125},{"right",0x127},{"space",0x20},{"capslock",0x14},{"numlock",0x190},{"scrolllock",0x91},{"printscreen",0x12c},{"pause",0x13},{"menu",0x15d},{"volumeup",0x1af},{"volumedown",0x1ae},{"mute",0x1ad},{"playpause",0x1b3},{"nexttrack",0x1b0},{"prevtrack",0x1b1} };

    static INPUT Key(int vk, bool ext, bool up, IntPtr layout) {
        var i = new INPUT { type = 1 }; i.u.ki.vk = (ushort)vk; i.u.ki.scan = (ushort)MapVirtualKeyEx((uint)vk, 0, layout); i.u.ki.flags = (ext ? 1u : 0) | (up ? 2u : 0); return i;
    }
    static INPUT Unit(char c, bool up) { var i = new INPUT { type = 1 }; i.u.ki.scan = c; i.u.ki.flags = 4u | (up ? 2u : 0); return i; }
    static INPUT Mouse(int x, int y, int data, uint flags) { var i = new INPUT(); i.u.mi.dx = x; i.u.mi.dy = y; i.u.mi.data = (uint)data; i.u.mi.flags = flags; return i; }

    static void Send(params INPUT[] all) {
        Note(all);
        if (all.Length > 0 && SendInput((uint)all.Length, all, Marshal.SizeOf(typeof(INPUT))) != all.Length) throw new Refused("Windows did not let the input through: the window in front may run as administrator, or the screen is locked");
    }

    static INPUT[] Keys(string key, bool up) {
        uint pid; var layout = GetKeyboardLayout(GetWindowThreadProcessId(GetForegroundWindow(), out pid)); int vk, n;
        if (names.TryGetValue(key, out vk)) return new[] { Key(vk & 0xff, vk > 0xff, up, layout) };
        if (key.Length == 4 && key.StartsWith("num") && int.TryParse(key.Substring(3), out n)) return new[] { Key(0x60 + n, false, up, layout) };
        if (key.Length > 1 && key[0] == 'f' && int.TryParse(key.Substring(1), out n) && n <= 24) return new[] { Key(0x6f + n, false, up, layout) };
        if (key.Length > 2 || key.Length == 2 && !char.IsSurrogate(key[0])) throw new Refused("Windows has no key \"" + key + "\"");
        int found = key.Length == 1 ? VkKeyScanEx(key[0], layout) : -1;
        if (found != -1) {
            var res = new List<INPUT>();
            if ((found & 0x100) != 0) res.Add(Key(0x10, false, up, layout));
            if ((found & 0x200) != 0) res.Add(Key(0x11, false, up, layout));
            if ((found & 0x400) != 0) res.Add(Key(0x12, false, up, layout));
            res.Add(Key(found & 0xff, false, up, layout)); if (up) res.Reverse();
            return res.ToArray();
        }
        if (key.Length == 1 && key[0] < 128 && char.IsLetterOrDigit(key[0])) return new[] { Key(char.ToUpperInvariant(key[0]), false, up, layout) };
        return key.Select(c => Unit(c, up)).ToArray();
    }

    static int Part(int v, int from, int size) { return (int)(((long)(v - from) * 65536 + 32768) / Math.Max(1, size)); }

    static void Do(Json step) {
        var what = step.Keys.First(); var a = (Json)step[what];
        switch (what) {
            case "move": {
                int x = I(a["x"]), y = I(a["y"]); POINT p;
                Send(Mouse(Part(x, GetSystemMetrics(76), GetSystemMetrics(78)), Part(y, GetSystemMetrics(77), GetSystemMetrics(79)), 0, 0xC001));
                if (GetCursorPos(out p) && (p.X != x || p.Y != y)) SetCursorPos(x, y);
                break;
            }
            case "down": case "up": {
                var b = (string)a["button"]; var down = what == "down";
                if (GetSystemMetrics(23) != 0) b = b == "left" ? "right" : b == "right" ? "left" : b;
                Send(Mouse(0, 0, 0, b == "left" ? (down ? 2u : 4u) : b == "right" ? (down ? 8u : 16u) : (down ? 32u : 64u)));
                held.RemoveAll(h => h.ContainsKey("down") && object.Equals(((Json)h["down"])["button"], a["button"])); if (down) held.Add(step);
                break;
            }
            case "moveby": Send(Mouse(I(a["x"]), I(a["y"]), 0, 1)); break;
            case "wheel": { int d = I(a["down"]), r = I(a["right"]); if (d != 0) Send(Mouse(0, 0, -d * 120, 0x800)); if (r != 0) Send(Mouse(0, 0, r * 120, 0x1000)); break; }
            case "press": { var k = Keys((string)a["key"], false); held.Add(step); Send(k); break; }
            case "let": { var k = Keys((string)a["key"], true); held.RemoveAll(h => h.ContainsKey("press") && object.Equals(((Json)h["press"])["key"], a["key"])); Send(k); break; }
            case "text": Send(((string)a["text"]).SelectMany(c => new[] { Unit(c, false), Unit(c, true) }).ToArray()); break;
        }
    }

    static void Release() {
        var all = held.ToArray(); held.Clear();
        foreach (var h in all.Reverse()) try { var down = h.ContainsKey("down"); Do(Of(down ? "up" : "let", h[down ? "down" : "press"])); } catch { }
    }

    static void Window(long id, object what) {
        var w = new IntPtr(id); var d = what as Json; var act = d == null ? (string)what : d.Keys.First(); var a = d == null ? null : (Json)d[act]; RECT r;
        if (!IsWindow(w)) throw new Refused("that window is closed");
        GetWindowRect(w, out r); var f = Frame(w); uint pid;
        switch (act) {
            case "focus":
                if (IsIconic(w)) ShowWindow(w, 9);
                SetForegroundWindow(w);
                if (GetForegroundWindow() != w) { Send(Mouse(0, 0, 0, 1)); SetForegroundWindow(w); }
                if (GetForegroundWindow() != w) {
                    uint me = GetCurrentThreadId(), other = GetWindowThreadProcessId(GetForegroundWindow(), out pid);
                    if (other != 0 && other != me && AttachThreadInput(me, other, true)) { BringWindowToTop(w); SetForegroundWindow(w); AttachThreadInput(me, other, false); }
                }
                if (GetForegroundWindow() != w) { Send(Keys("alt", false)); Send(Keys("alt", true)); SetForegroundWindow(w); }
                break;
            case "move": SetWindowPos(w, IntPtr.Zero, I(a["x"]) - (f.L - r.L), I(a["y"]) - (f.T - r.T), 0, 0, 0x15); break;
            case "size": SetWindowPos(w, IntPtr.Zero, 0, 0, I(a["w"]) + (r.R - r.L) - (f.R - f.L), I(a["h"]) + (r.B - r.T) - (f.B - f.T), 0x16); break;
            case "minimise": ShowWindowAsync(w, 6); break;
            case "maximise": ShowWindowAsync(w, 3); break;
            case "restore": ShowWindowAsync(w, 4); break;
            case "behind": SetWindowPos(w, new IntPtr(L(a["id"])), 0, 0, 0, 0, 0x4013); break;
            case "close": PostMessage(w, 0x10, IntPtr.Zero, IntPtr.Zero); break;
        }
    }

    static void Shell(string file, string args) {
        var i = new SHELLEXECUTEINFO { mask = 0x500, file = file, args = args == "" ? null : args, dir = Environment.GetFolderPath(Environment.SpecialFolder.UserProfile), show = 4 };
        i.size = Marshal.SizeOf(i);
        if (!ShellExecuteEx(ref i)) throw new Refused(new System.ComponentModel.Win32Exception(Marshal.GetLastWin32Error()).Message);
    }

    static string Quote(string a) {
        if (a != "" && a.IndexOfAny(new[] { ' ', '\t', '"' }) < 0) return a;
        var s = new StringBuilder("\""); int n = 0;
        foreach (var c in a) { if (c == '\\') n++; else { if (c == '"') s.Append('\\', n + 1); n = 0; } s.Append(c); }
        return s.Append('\\', n).Append('"').ToString();
    }

    static void Open(string name, IEnumerable args) {
        var line = string.Join(" ", args.Cast<object>().Select(a => Quote((string)a)));
        if (name == "~" || name.StartsWith("~/") || name.StartsWith("~\\")) name = Environment.GetFolderPath(Environment.SpecialFolder.UserProfile) + name.Substring(1);
        string first;
        try { Shell(name, line); return; } catch (Refused e) { first = e.Message; }
        var low = Squash(name).ToLowerInvariant(); if (low.EndsWith(".exe")) low = low.Substring(0, low.Length - 4);
        dynamic folder = ((dynamic)Activator.CreateInstance(Type.GetTypeFromProgID("Shell.Application"))).NameSpace("shell:AppsFolder");
        string best = null; int rank = int.MaxValue;
        foreach (dynamic i in folder.Items()) {
            string c = ((string)i.Name).ToLowerInvariant();
            int k = c == low ? 0 : c.StartsWith(low) ? 1000 + c.Length : low.Split(' ').All(x => c.Contains(x)) ? 100000 + c.Length : int.MaxValue;
            if (k < rank) { rank = k; best = (string)i.Path; }
        }
        if (best == null) throw new Refused("\"" + name + "\" is no program, file or address here (" + first + ")");
        Shell("shell:AppsFolder\\" + best, line);
    }

    static void Board(Action f) {
        for (int i = 0; i < 20; i++) { if (OpenClipboard(IntPtr.Zero)) { try { f(); } finally { CloseClipboard(); } return; } Thread.Sleep(15); }
        throw new Refused("another program keeps the clipboard to itself");
    }

    static string Clipboard() {
        foreach (var n in new[] { "ExcludeClipboardContentFromMonitorProcessing", "Clipboard Viewer Ignore" })
            if (IsClipboardFormatAvailable(RegisterClipboardFormat(n))) throw new Refused("the clipboard holds something a program marked as secret (a password, most likely): it is not read");
        var s = "";
        Board(() => { var h = GetClipboardData(13); if (h != IntPtr.Zero) { var p = GlobalLock(h); if (p != IntPtr.Zero) { s = Marshal.PtrToStringUni(p); GlobalUnlock(h); } } });
        return s.Replace("\r\n", "\n");
    }

    static void Copy(string s) {
        var c = (s.Replace("\r\n", "\n").Replace("\n", "\r\n") + "\0").ToCharArray();
        Board(() => { EmptyClipboard(); var h = GlobalAlloc(2, (UIntPtr)(uint)(c.Length * 2)); var p = GlobalLock(h); Marshal.Copy(c, 0, p, c.Length); GlobalUnlock(h); SetClipboardData(13, h); });
    }

    static object Pointer() {
        var c = new CURSORINFO(); c.size = Marshal.SizeOf(c); var ok = GetCursorInfo(ref c);
        return Of("x", c.pos.X, "y", c.pos.Y, "hidden", !ok || c.flags != 1, "esc", GetAsyncKeyState(0x1b) < 0);
    }

    static string Closed() {
        const string why = "Windows shows its own security question, or the screen is locked";
        var d = OpenInputDesktop(0, false, 1); if (d == IntPtr.Zero) return why;
        var s = new StringBuilder(128); var ok = GetUserObjectInformation(d, 2, s, 256, IntPtr.Zero); CloseDesktop(d);
        return ok && s.ToString().Equals("winlogon", StringComparison.OrdinalIgnoreCase) ? why : null;
    }

    static long Began(uint pid) { var h = OpenProcess(0x1000, false, pid); if (h == IntPtr.Zero) return 0; long a, b, c, d; GetProcessTimes(h, out a, out b, out c, out d); CloseHandle(h); return a; }

    // The processes Meccha runs in, and on this side of WSL the terminals it
    // is shown in.
    static List<uint> Own() {
        var all = new Dictionary<uint, PROCESSENTRY32>(); var s = CreateToolhelp32Snapshot(2, 0);
        var e = new PROCESSENTRY32(); e.size = (uint)Marshal.SizeOf(e);
        for (var more = Process32FirstW(s, ref e); more; more = Process32NextW(s, ref e)) all[e.pid] = e;
        CloseHandle(s);
        var stop = new HashSet<string> { "explorer.exe", "services.exe", "svchost.exe", "wininit.exe", "winlogon.exe", "userinit.exe", "csrss.exe", "sihost.exe" }; var res = new List<uint>();
        Action<uint> up = pid => {
            PROCESSENTRY32 p;
            while (all.TryGetValue(pid, out p) && !res.Contains(pid) && !stop.Contains(p.file.ToLowerInvariant())) { res.Add(pid); if (Began(p.parent) > Began(pid)) break; pid = p.parent; }
        };
        up((uint)Process.GetCurrentProcess().Id);
        foreach (var w in all.Values.Where(p => p.file.Equals("wsl.exe", StringComparison.OrdinalIgnoreCase)).ToList()) up(w.pid);
        var con = GetConsoleWindow();
        if (con != IntPtr.Zero) foreach (var w in new[] { con, GetAncestor(con, 3) }) { uint pid; GetWindowThreadProcessId(w, out pid); if (pid != 0 && !res.Contains(pid)) res.Add(pid); }
        return res;
    }

    static object Answer(Json q) {
        switch ((string)q["do"]) {
            case "screens": return Screens();
            case "windows": return Windows();
            case "tree": return Tree(L(q["window"]), I(q["most"]));
            case "again": return null;
            case "node": return One((string)q["id"]);
            case "under": return Under(L(q["window"]), I(q["x"]), I(q["y"]), (string)q["until"]);
            case "focus": return Focus();
            case "act": return Act((string)q["id"], q["act"]);
            case "capture": return Png(Shot((Json)q["area"]));
            case "portrait": return Portrait(L(q["window"]));
            case "glimpse": return Glimpse((Json)q["area"]);
            case "at": { var p = new POINT(); p.X = I(q["x"]); p.Y = I(q["y"]); var w = GetAncestor(WindowFromPoint(p), 2); return w == IntPtr.Zero ? null : (object)w.ToInt64(); }
            case "pointer": return Pointer();
            case "person": return Person();
            // Only Meccha for Windows hands input to one window alone.
            case "takes": return "no";
            case "deliver": throw new Refused("this window takes only the real mouse and keyboard");
            case "cursor": return null;
            case "input": foreach (var s in (IEnumerable)q["steps"]) Do((Json)s); return null;
            case "window": Window(L(q["id"]), q["what"]); return null;
            case "open": Open((string)q["name"], (IEnumerable)q["args"]); return null;
            case "clipboard": return Clipboard();
            case "copy": Copy((string)q["text"]); return null;
            case "own": return own ?? (own = Own());
            case "closed": return Closed();
            case "release": Release(); return null;
        }
        throw new Refused("the helper does not know " + q["do"]);
    }

    public static void Serve() {
        SetThreadDpiAwarenessContext(new IntPtr(-4));
        raised = Raised((uint)Process.GetCurrentProcess().Id);
        whole = Cache(TreeScope.Subtree); one = Cache(TreeScope.Element);
        var utf8 = new UTF8Encoding(false); var json = new JavaScriptSerializer { MaxJsonLength = int.MaxValue, RecursionLimit = 1000 };
        var read = new StreamReader(Console.OpenStandardInput(), utf8); var say = new StreamWriter(Console.OpenStandardOutput(), utf8) { AutoFlush = true, NewLine = "\n" };
        say.WriteLine("{\"ok\":\"desk\"}");
        string line;
        while ((line = read.ReadLine()) != null) {
            if (line.Trim() == "") continue;
            Json res;
            try { res = Of("ok", Answer(json.Deserialize<Json>(line))); } catch (Exception e) { res = Of("error", e.Message); }
            say.WriteLine(json.Serialize(res));
        }
        Release();
    }
}
'@
[Desk]::Serve()
} catch { [Console]::Out.WriteLine('{"error":' + (ConvertTo-Json ("" + $_.Exception.Message)) + '}') }
