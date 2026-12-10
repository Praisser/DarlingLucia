using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Globalization;
using System.IO;
using System.Linq;
using System.Reflection;
using System.Runtime.InteropServices;
using System.Text;
using System.Text.RegularExpressions;
using System.Web.Script.Serialization;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Interop;
using System.Windows.Markup;
using System.Windows.Media;
using System.Windows.Media.Animation;
using System.Windows.Media.Imaging;
using System.Windows.Threading;
using Microsoft.Win32;
using Forms = System.Windows.Forms;

namespace DarlingLuciaTest
{
    public sealed class Profile
    {
        public string Resolution = "1080p";
        public string Upscaler = "quality";
        public string DlssPreset = "K";
        public string Display = "borderless";
        public string Console = "series-s";
        public string FrameGeneration = "off";
        public string FgType = "auto";
        public string StreamBudget = "0";
        public string LodScale = "default";
        public string TextureDetail = "default";
        public string RecordingWorkers = "default";
        public string Reverb = "default";
        public string Controls = "auto";
        public string Cap = "30";
        public bool RayTracing;
        public bool SkipIntro;
        public bool DynRes;
        public bool Hdr;
        public bool ModMenu = true;

        public Profile Copy() { return (Profile)MemberwiseClone(); }
    }

    public sealed class Session
    {
        public string LogName;
        public string Profile;
        public string Date;
        public string Result;
        public double AverageFps;
        public int FpsSamples;
        public Profile Launched;
    }

    /// <summary>What the launcher detects about this PC: CPU, memory and the largest GPU.</summary>
    public sealed class HardwareInfo
    {
        public string Cpu = "Unknown CPU";
        public int LogicalCores;
        public double RamGb;
        public string Gpu = "Unknown GPU";
        public double VramGb;
        public uint VendorId;

        public bool Nvidia { get { return VendorId == 0x10DE; } }

        public string Line()
        {
            return Cpu + " (" + LogicalCores.ToString(CultureInfo.InvariantCulture) + "T) · " + Gpu + " ("
                + VramGb.ToString("0.0", CultureInfo.InvariantCulture) + " GB VRAM) · "
                + Math.Round(RamGb).ToString("0", CultureInfo.InvariantCulture) + " GB RAM";
        }

        public string Summary()
        {
            return "Detected: " + Cpu + " · " + Gpu + " (" + VramGb.ToString("0.0", CultureInfo.InvariantCulture)
                + " GB VRAM) · " + Math.Round(RamGb).ToString("0", CultureInfo.InvariantCulture) + " GB RAM";
        }
    }

    internal static class Hardware
    {
        [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
        private struct AdapterDesc1
        {
            [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 128)] public string Description;
            public uint VendorId;
            public uint DeviceId;
            public uint SubSysId;
            public uint Revision;
            public UIntPtr DedicatedVideoMemory;
            public UIntPtr DedicatedSystemMemory;
            public UIntPtr SharedSystemMemory;
            public uint LuidLow;
            public int LuidHigh;
            public uint Flags;
        }

        // Only the methods called are typed; the others hold their vtable slots.
        [ComImport, Guid("29038f61-3839-4626-91fd-086879011a05"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
        private interface IDXGIAdapter1
        {
            void SetPrivateData();
            void SetPrivateDataInterface();
            void GetPrivateData();
            void GetParent();
            void EnumOutputs();
            void GetDesc();
            void CheckInterfaceSupport();
            [PreserveSig] int GetDesc1(out AdapterDesc1 desc);
        }

        [ComImport, Guid("770aae78-f26f-4dba-a829-253c83d1b387"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
        private interface IDXGIFactory1
        {
            void SetPrivateData();
            void SetPrivateDataInterface();
            void GetPrivateData();
            void GetParent();
            void EnumAdapters();
            void MakeWindowAssociation();
            void GetWindowAssociation();
            void CreateSwapChain();
            void CreateSoftwareAdapter();
            [PreserveSig] int EnumAdapters1(uint index, out IDXGIAdapter1 adapter);
        }

        [StructLayout(LayoutKind.Sequential)]
        private struct MemoryStatusEx
        {
            public uint Length;
            public uint MemoryLoad;
            public ulong TotalPhys;
            public ulong AvailPhys;
            public ulong TotalPageFile;
            public ulong AvailPageFile;
            public ulong TotalVirtual;
            public ulong AvailVirtual;
            public ulong AvailExtendedVirtual;
        }

        [DllImport("dxgi.dll")]
        private static extern int CreateDXGIFactory1(ref Guid riid, out IntPtr factory);

        [DllImport("kernel32.dll", SetLastError = true)]
        [return: MarshalAs(UnmanagedType.Bool)]
        private static extern bool GetPhysicallyInstalledSystemMemory(out ulong kilobytes);

        [DllImport("kernel32.dll", SetLastError = true)]
        [return: MarshalAs(UnmanagedType.Bool)]
        private static extern bool GlobalMemoryStatusEx(ref MemoryStatusEx status);

        private const double GiB = 1024.0 * 1024 * 1024;

        public static HardwareInfo Detect()
        {
            HardwareInfo hw = new HardwareInfo();
            hw.LogicalCores = Environment.ProcessorCount;
            try
            {
                using (RegistryKey cpu = Registry.LocalMachine.OpenSubKey(@"HARDWARE\DESCRIPTION\System\CentralProcessor\0"))
                {
                    string name = cpu == null ? null : cpu.GetValue("ProcessorNameString") as string;
                    if (!String.IsNullOrWhiteSpace(name)) hw.Cpu = CleanCpuName(name);
                }
            }
            catch (Exception) { }
            try
            {
                ulong kilobytes;
                if (GetPhysicallyInstalledSystemMemory(out kilobytes) && kilobytes > 0)
                    hw.RamGb = kilobytes / 1024.0 / 1024.0;
                else
                {
                    MemoryStatusEx status = new MemoryStatusEx();
                    status.Length = (uint)Marshal.SizeOf(typeof(MemoryStatusEx));
                    if (GlobalMemoryStatusEx(ref status)) hw.RamGb = status.TotalPhys / GiB;
                }
            }
            catch (Exception) { }
            if (!DetectDxgi(hw)) DetectRegistryGpu(hw);
            return hw;
        }

        // The size on the box: Windows keeps a little of the card's memory, so an 8 GB card reads 7.8 GB.
        internal static double BoardGb(double gb)
        {
            double whole = Math.Ceiling(gb);
            return whole - gb <= 0.25 ? whole : gb;
        }

        internal static string CleanCpuName(string name)
        {
            string clean = Regex.Replace(name, @"\((R|TM|tm)\)", "");
            clean = Regex.Replace(clean, @"\s+CPU\s*@.*$", "");
            clean = Regex.Replace(clean, @"\s+with\s+Radeon.*$", "", RegexOptions.IgnoreCase);
            clean = Regex.Replace(clean, @"\s+\d+-Core\s+Processor$", "", RegexOptions.IgnoreCase);
            return Regex.Replace(clean, @"\s+", " ").Trim();
        }

        // The hardware adapter with the most dedicated memory (64-bit, so cards above 4 GB read right).
        private static bool DetectDxgi(HardwareInfo hw)
        {
            IntPtr raw = IntPtr.Zero;
            object factoryObject = null;
            try
            {
                Guid iid = typeof(IDXGIFactory1).GUID;
                if (CreateDXGIFactory1(ref iid, out raw) < 0 || raw == IntPtr.Zero) return false;
                factoryObject = Marshal.GetObjectForIUnknown(raw);
                IDXGIFactory1 factory = (IDXGIFactory1)factoryObject;
                bool found = false;
                ulong best = 0;
                for (uint i = 0; i < 16; i++)
                {
                    IDXGIAdapter1 adapter;
                    if (factory.EnumAdapters1(i, out adapter) < 0 || adapter == null) break;
                    try
                    {
                        AdapterDesc1 desc;
                        if (adapter.GetDesc1(out desc) < 0 || (desc.Flags & 2) != 0) continue;
                        ulong memory = desc.DedicatedVideoMemory.ToUInt64();
                        if (found && memory <= best) continue;
                        found = true;
                        best = memory;
                        hw.Gpu = (desc.Description ?? "").Trim();
                        hw.VendorId = desc.VendorId;
                        hw.VramGb = BoardGb(memory / GiB);
                    }
                    finally { Marshal.ReleaseComObject(adapter); }
                }
                return found;
            }
            catch (Exception) { return false; }
            finally
            {
                if (factoryObject != null) Marshal.ReleaseComObject(factoryObject);
                if (raw != IntPtr.Zero) Marshal.Release(raw);
            }
        }

        private static void DetectRegistryGpu(HardwareInfo hw)
        {
            try
            {
                using (RegistryKey adapters = Registry.LocalMachine.OpenSubKey(
                    @"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}"))
                {
                    if (adapters == null) return;
                    double best = -1;
                    foreach (string sub in adapters.GetSubKeyNames())
                    {
                        if (sub.Length != 4 || !sub.All(Char.IsDigit)) continue;
                        using (RegistryKey key = adapters.OpenSubKey(sub))
                        {
                            if (key == null) continue;
                            object size = key.GetValue("HardwareInformation.qwMemorySize");
                            double memory = size is long ? (long)size / GiB : 0;
                            if (memory <= best) continue;
                            best = memory;
                            hw.VramGb = BoardGb(memory);
                            hw.Gpu = (key.GetValue("DriverDesc") as string ?? hw.Gpu).Trim();
                            string id = (key.GetValue("MatchingDeviceId") as string ?? "").ToLowerInvariant();
                            hw.VendorId = id.Contains("ven_10de") ? 0x10DEu : id.Contains("ven_1002") ? 0x1002u : id.Contains("ven_8086") ? 0x8086u : 0u;
                        }
                    }
                }
            }
            catch (Exception) { }
        }
    }

    public sealed class Settings
    {
        public string Runtime = Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "bin", "DarlingLucia.exe");
        public string Game = "";
        public bool UseTestMenu = false;
        public bool AllowNativeMods = true;
        public bool SkipNvHeapPrompt;
        public string DotColor = "#A496FF";
        public Profile Current = new Profile();
        public Profile Working;
        public Session Latest;
    }

    internal sealed class Launcher
    {
        [DllImport("dwmapi.dll")]
        private static extern int DwmSetWindowAttribute(IntPtr hwnd, int attribute, ref int value, int size);

        private static readonly Regex FpsLine = new Regex(
            @"host: (\d+(?:\.\d+)?) fps, .*?\b([\d,]+) draws/frame",
            RegexOptions.Compiled | RegexOptions.CultureInvariant);
        // A frame report: fps, ms a frame, preparing, draws a frame (as Measure-Run.ps1 and AGENTS.md read it).
        private static readonly Regex ReportLine = new Regex(
            @"(\d+\.\d+) fps, (\d+\.\d+) ms/frame \((\d+\.\d+) ms preparing:.*? ([\d,]+) draws/frame",
            RegexOptions.Compiled | RegexOptions.CultureInvariant);
        private static readonly Regex BeingMade = new Regex(@"\((\d+) being made\)", RegexOptions.Compiled | RegexOptions.CultureInvariant);
        private static readonly Regex CardMemory = new Regex(@"card's own: budget \d+ MB, in use (\d+) MB", RegexOptions.Compiled | RegexOptions.CultureInvariant);
        private static readonly Regex AnyMemory = new Regex(@"in use (\d+) MB", RegexOptions.Compiled | RegexOptions.CultureInvariant);
        private static readonly Regex VersionLine = new Regex(@"(?:version=|^\uFEFF?)(DarlingLucia v[^ |]+ \([^)]*\))", RegexOptions.Compiled | RegexOptions.CultureInvariant);
        private static readonly Regex SessionLogName = new Regex(@"^\d{4}-\d{2}-\d{2}_\d{2}-\d{2}-\d{2}-\d{3}\.log$", RegexOptions.Compiled | RegexOptions.CultureInvariant);
        private const string ColdNotice = "First run compiles shaders \u2014 check FPS on your 2nd run or use Warm up shaders in Setup.";
        private readonly Window window;
        private readonly string stateDir;
        private readonly JavaScriptSerializer json = new JavaScriptSerializer();
        private readonly List<string> recentLines = new List<string>();
        private readonly DispatcherTimer timer;
        private readonly Settings settings;
        private HardwareInfo hardware;
        private Process process;
        private StreamWriter log;
        private Profile launchedProfile;
        private bool hasGameplay;
        private bool confirmed;
        private bool nvHeapWarned;
        private bool deviceRemoved;
        private bool syncing;
        private bool syncingQuickPreset;
        private string status;
        private string detail;
        private double fpsSum;
        private int fpsSamples;
        private string visiblePage;

        private string SettingsFile { get { return Path.Combine(stateDir, "settings.json"); } }
        private string LogFolder { get { return Path.Combine(stateDir, "Logs"); } }
        private string TestRuntime { get { return Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "Mod Menu Test", "bin", "DarlingLucia.exe"); } }
        private string ActiveRuntime { get { return settings.UseTestMenu ? TestRuntime : settings.Runtime; } }

        [STAThread]
        private static int Main(string[] args)
        {
            try
            {
                Application app = new Application();
                app.DispatcherUnhandledException += delegate(object s, DispatcherUnhandledExceptionEventArgs e)
                {
                    try { File.WriteAllText(Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "launcher-crash.log"), e.Exception.ToString()); } catch { }
                    MessageBox.Show(e.Exception.ToString(), "DarlingLucia Launcher Error", MessageBoxButton.OK, MessageBoxImage.Error);
                    e.Handled = true;
                };
                Window view = LoadView();
                if (args.Length > 0 && args[0] == "--benchmark-report")
                {
                    // Read-only: the report Copy benchmark report makes, written to a file instead of the clipboard.
                    Launcher reader = new Launcher(view, args.Length > 1 ? args[1] : AppDomain.CurrentDomain.BaseDirectory);
                    string report = reader.LatestReport();
                    File.WriteAllText(Path.Combine(Path.GetTempPath(), "DarlingLucia-benchmark-report.md"), report ?? "No session log found.");
                    return report == null ? 2 : 0;
                }
                if (args.Length > 0 && args[0] == "--self-test")
                {
                    Launcher test = new Launcher(view, Path.Combine(Path.GetTempPath(), "DarlingLucia Test " + Guid.NewGuid().ToString("N")));
                    test.SelfTest(args.Length > 1 ? args[1] : null);
                    return 0;
                }
                bool firstInstance;
                using (System.Threading.Mutex single = new System.Threading.Mutex(true, "DarlingLucia.Launcher.v2", out firstInstance))
                {
                    if (!firstInstance)
                    {
                        MessageBox.Show("DarlingLucia Launcher is already open.", view.Title);
                        return 0;
                    }
                    new Launcher(view, AppDomain.CurrentDomain.BaseDirectory);
                    return app.Run(view);
                }
            }
            catch (Exception ex)
            {
                try { File.WriteAllText(Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "launcher-crash.log"), ex.ToString()); } catch { }
                if (args.Length > 0 && args[0] == "--self-test")
                    File.WriteAllText(Path.Combine(Path.GetTempPath(), "DarlingLucia-Test-self-test.txt"), ex.ToString());
                else
                    MessageBox.Show(ex.ToString(), "DarlingLucia Launcher Error", MessageBoxButton.OK, MessageBoxImage.Error);
                return 1;
            }
        }

        private static Window LoadView()
        {
            using (Stream resource = Assembly.GetExecutingAssembly().GetManifestResourceStream("Launcher.xaml"))
            using (StreamReader markup = new StreamReader(resource))
            {
                string assembly = Assembly.GetExecutingAssembly().GetName().Name;
                string xaml = markup.ReadToEnd().Replace("xmlns:fx=\"clr-namespace:DarlingLuciaTest\"",
                    "xmlns:fx=\"clr-namespace:DarlingLuciaTest;assembly=" + assembly + "\"");
                return (Window)XamlReader.Parse(xaml);
            }
        }

        private Launcher(Window view, string storage)
        {
            window = view;
            stateDir = storage;
            hardware = Hardware.Detect();
            // First run only: never replace a settings.json the user already has.
            bool firstRun = !File.Exists(SettingsFile);
            settings = Load();
            if (firstRun) settings.Current = RecommendedInitialProfile(hardware);
            if (String.IsNullOrWhiteSpace(settings.Game))
            {
                string marker = Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "game-dir.txt");
                if (File.Exists(marker)) settings.Game = File.ReadAllText(marker).Trim();
            }
            if (String.IsNullOrWhiteSpace(settings.Runtime) || !File.Exists(settings.Runtime))
            {
                string localBin = Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "bin", "DarlingLucia.exe");
                if (File.Exists(localBin)) settings.Runtime = localBin;
            }
            window.FontFamily = new FontFamily(new Uri("pack://application:,,,/"), "./fonts/#Poppins");
            SetDotColor(ReadDotColor(settings.DotColor));
            SetWindowIcon();
            window.SourceInitialized += delegate { StyleTitleBar(new WindowInteropHelper(window).Handle); };
            AddOptions("Resolution", "720p · 1280 × 720", "720p", "936p · 1664 × 936", "936p",
                "1080p · 1920 × 1080", "1080p", "1440p · 2560 × 1440", "1440p",
                "Ultrawide · 3440 × 1440", "3440x1440", "4K · 3840 × 2160", "4k");
            AddOptions("Upscaler", "DLSS Quality", "quality", "DLSS Balanced", "balanced",
                "DLSS Performance", "performance", "DLSS Ultra Performance", "ultra-performance",
                "DLSS Ultra Quality", "ultra-quality", "DLAA", "dlaa",
                "AMD FSR 3 Quality", "fsr-quality", "AMD FSR 3 Balanced", "fsr-balanced",
                "AMD FSR 3 Performance", "fsr-performance", "Xbox upscaler (experimental)", "off");
            AddOptions("DlssPreset", "Preset K (clean edges)", "K", "Preset E (CNN, no halo)", "E",
                "Preset M (default)", "M");
            AddOptions("DisplayMode", "Borderless", "borderless", "Windowed", "windowed", "Fullscreen", "fullscreen");
            AddOptions("FrameCap", "Game default", "0", "30 FPS", "30", "40 FPS", "40", "60 FPS", "60");
            AddOptions("ControlsMode", "Auto (default)", "auto", "Mouse & Keyboard", "mnk", "Controller only", "gamepad");
            AddOptions("ConsoleProfile", "Xbox Series S", "series-s", "Xbox Series X", "series-x");
            AddOptions("StreamBudget", "Auto (default)", "0", "2048 MiB", "2048", "2500 MiB", "2500", "3072 MiB", "3072",
                "4096 MB", "4096", "6144 MB", "6144", "8192 MB", "8192");
            AddOptions("LodScale", "Game default", "default", "75%", "0.75", "50%", "0.5", "25%", "0.25");
            AddOptions("TextureDetail", "Game default", "default", "Full", "full", "One level down", "1 level down", "Two levels down", "2 levels down");
            AddOptions("RecordingWorkers", "Runtime default", "default", "5", "5", "6", "6", "7", "7", "8", "8");
            AddOptions("Reverb", "On (default)", "default", "Off, dry sound (saves CPU)", "dry");
            AddOptions("FrameGeneration", "Off", "off", "Auto 2×", "2x", "Auto 3×", "3x", "Auto 4×", "4x");
            AddOptions("FgType", "Auto", "auto", "NVIDIA DLSS", "dlss", "AMD FSR", "fsr", "Motion-vector FG", "mvfg");
            AddOptions("QuickProfile", "Recommended", "recommended", "Performance", "performance",
                "720p DLAA", "dlaa", "Low spec", "lowspec", "Custom settings", "custom");

            Button("MinimizeWindow").Click += delegate { SystemCommands.MinimizeWindow(window); };
            Button("MaximizeWindow").Click += delegate
            {
                if (window.WindowState == WindowState.Maximized) SystemCommands.RestoreWindow(window);
                else SystemCommands.MaximizeWindow(window);
            };
            Button("CloseWindow").Click += delegate { SystemCommands.CloseWindow(window); };
            Button("PickDotColor").Click += delegate { PickDotColor(); };
            window.StateChanged += delegate { UpdateMaximizeButton(); };
            Button("NavPlay").Click += delegate { ShowPage("Play"); };
            Button("NavGraphics").Click += delegate { ShowPage(visiblePage == "Graphics" ? "Play" : "Graphics"); };
            Button("NavSessions").Click += delegate { ShowPage(visiblePage == "Sessions" ? "Play" : "Sessions"); };
            Button("NavSetup").Click += delegate { ShowPage(visiblePage == "Setup" ? "Play" : "Setup"); };
            Button("CloseDrawer").Click += delegate { DismissDrawer(); };
            window.PreviewKeyDown += delegate(object sender, System.Windows.Input.KeyEventArgs e)
            {
                if (e.Key != System.Windows.Input.Key.Escape || visiblePage == "Play") return;
                if (new[] { "Resolution", "Upscaler", "DlssPreset", "DisplayMode", "FrameCap", "ControlsMode", "ConsoleProfile", "StreamBudget", "LodScale", "TextureDetail", "RecordingWorkers", "Reverb", "FrameGeneration", "FgType" }
                    .Any(name => Find<ComboBox>(name).IsDropDownOpen)) return;
                e.Handled = true;
                DismissDrawer();
            };
            Button("PlayButton").Click += delegate { Start(settings.Current); };
            Button("EditButton").Click += delegate { ShowPage("Graphics"); };
            Button("ViewSession").Click += delegate { ShowPage("Sessions"); };
            Button("RetryButton").Click += delegate { Start(settings.Working); };
            Button("ConfirmButton").Click += delegate { Confirm(); };
            Button("Recommended").Click += delegate { ApplyPreset("recommended"); };
            Button("Performance").Click += delegate { ApplyPreset("performance"); };
            Button("Native720").Click += delegate { ApplyPreset("dlaa"); };
            Find<ComboBox>("QuickProfile").SelectionChanged += delegate(object sender, SelectionChangedEventArgs change)
            {
                if (syncingQuickPreset || change.AddedItems.Count == 0) return;
                ComboBoxItem item = change.AddedItems[0] as ComboBoxItem;
                if (item == null) return;
                string preset = (string)item.Tag;
                if (preset == "custom") ShowPage("Graphics");
                else ApplyPreset(preset);
            };
            Button("BrowseRuntime").Click += delegate { BrowseRuntime(); };
            Button("BrowseGame").Click += delegate { BrowseGame(); };
            Button("SaveSetup").Click += delegate { SaveLocations(); };
            Button("OpenLogs").Click += delegate { RevealFolder(LogFolder); };
            Button("CopyReport").Click += delegate { CopyBenchmarkReport(); };
            Button("OpenDataFolder").Click += delegate { RevealFolder(Path.Combine(stateDir, "Data")); };
            Button("OpenCacheFolder").Click += delegate { RevealFolder(Path.Combine(stateDir, "Cache")); };
            Button("OpenModsFolder").Click += delegate { RevealFolder(Path.Combine(Path.GetDirectoryName(ActiveRuntime) ?? stateDir, "mods")); };
            Button("WarmupShaders").Click += delegate { Start(settings.Current, true); };
            Button("SetupD3d12").Click += delegate { RunTool("Setup D3D12", "get-d3d12"); };
            Button("SetupDlss").Click += delegate { RunTool("Setup DLSS", "get-dlss"); };
            Button("SetupFsr").Click += delegate { RunTool("Setup FSR", "get-fsr"); };
            Button("ApplyNvProfile").Click += delegate { ApplyNvProfileElevated(); };
            Button("ZipLogs").Click += delegate { RunTool("Zip logs", "zip-logs"); };
            foreach (string name in new[] { "Resolution", "Upscaler", "DlssPreset", "DisplayMode", "FrameCap", "ControlsMode", "ConsoleProfile", "StreamBudget", "LodScale", "TextureDetail", "RecordingWorkers", "Reverb", "FrameGeneration", "FgType" })
                Find<ComboBox>(name).SelectionChanged += delegate { UpdateProfile(); };
            foreach (string name in new[] { "RayTracing", "SkipIntro", "DynRes", "HdrOutput", "ModMenu" })
            {
                Find<CheckBox>(name).Checked += delegate { UpdateProfile(); };
                Find<CheckBox>(name).Unchecked += delegate { UpdateProfile(); };
            }
            window.Closing += delegate(object sender, System.ComponentModel.CancelEventArgs e)
            {
                if (process != null)
                {
                    e.Cancel = true;
                    MessageBox.Show(window, "Close the game before exiting the test launcher. You can minimize this window.",
                        window.Title, MessageBoxButton.OK, MessageBoxImage.Information);
                }
            };

            timer = new DispatcherTimer { Interval = TimeSpan.FromMilliseconds(500) };
            timer.Tick += delegate { UpdateSessionView(); };
            Find<TextBox>("RuntimePath").Text = settings.Runtime;
            Find<TextBox>("GamePath").Text = settings.Game;
            Find<CheckBox>("UseTestMenu").IsChecked = settings.UseTestMenu;
            Find<CheckBox>("AllowNativeMods").IsChecked = settings.AllowNativeMods;
            SyncProfile();
            RestoreTail();
            ShowPage("Play");
        }

        private T Find<T>(string name) where T : class
        {
            T element = window.FindName(name) as T;
            if (element == null)
                throw new InvalidOperationException("Launcher control not found: " + name);
            return element;
        }

        private Button Button(string name) { return Find<Button>(name); }
        private void Text(string name, string value) { Find<TextBlock>(name).Text = value; }

        private static void StyleTitleBar(IntPtr handle)
        {
            const int immersiveDarkMode = 20;
            const int captionColor = 35;
            const int textColor = 36;
            int dark = 1;
            int background = 0;
            int foreground = 0x00FAF2F4;
            if (DwmSetWindowAttribute(handle, immersiveDarkMode, ref dark, sizeof(int)) < 0)
                DwmSetWindowAttribute(handle, 19, ref dark, sizeof(int));
            DwmSetWindowAttribute(handle, captionColor, ref background, sizeof(int));
            DwmSetWindowAttribute(handle, textColor, ref foreground, sizeof(int));
        }

        private void UpdateMaximizeButton()
        {
            bool maximized = window.WindowState == WindowState.Maximized;
            Find<System.Windows.Shapes.Path>("MaximizeGlyph").Data = Geometry.Parse(maximized ?
                "M .5,3.5 H 6.5 V 9.5 H .5 Z M 3.5,3.5 V .5 H 9.5 V 6.5 H 6.5" :
                "M .5,.5 H 9.5 V 9.5 H .5 Z");
            Button button = Button("MaximizeWindow");
            button.ToolTip = maximized ? "Restore window" : "Maximize";
            System.Windows.Automation.AutomationProperties.SetName(button, (string)button.ToolTip);
        }

        private void SetWindowIcon()
        {
            DrawingVisual mark = new DrawingVisual();
            using (DrawingContext drawing = mark.RenderOpen())
            {
                drawing.DrawRoundedRectangle((Brush)window.Resources["PlayFill"], null, new Rect(0, 0, 32, 32), 8, 8);
                Pen outline = new Pen((Brush)new BrushConverter().ConvertFromString("#161021"), 2.4);
                outline.LineJoin = PenLineJoin.Round;
                outline.StartLineCap = outline.EndLineCap = PenLineCap.Round;
                drawing.DrawGeometry(null, outline, Geometry.Parse("M 9,24 L 9,8 L 16,8 C 26,8 26,24 16,24 Z M 14,13 L 14,19 L 17,19"));
            }
            RenderTargetBitmap icon = new RenderTargetBitmap(32, 32, 96, 96, PixelFormats.Pbgra32);
            icon.Render(mark);
            icon.Freeze();
            window.Icon = icon;
        }

        private static Color ReadDotColor(string text)
        {
            uint value;
            if (text != null && text.Length == 7 && text[0] == '#' &&
                UInt32.TryParse(text.Substring(1), NumberStyles.HexNumber, CultureInfo.InvariantCulture, out value))
                return Color.FromRgb((byte)(value >> 16), (byte)(value >> 8), (byte)value);
            return MotionTheme.DefaultColor;
        }

        private void SetDotColor(Color color)
        {
            MotionTheme.SetDotColor(window, color);
            Find<System.Windows.Shapes.Ellipse>("DotSwatch").Fill = new SolidColorBrush(color);
            settings.DotColor = String.Format(CultureInfo.InvariantCulture, "#{0:X2}{1:X2}{2:X2}", color.R, color.G, color.B);
        }

        private void PickDotColor()
        {
            Color current = ReadDotColor(settings.DotColor);
            using (Forms.ColorDialog picker = new Forms.ColorDialog
            {
                FullOpen = true,
                AnyColor = true,
                Color = System.Drawing.Color.FromArgb(current.R, current.G, current.B)
            })
            {
                if (picker.ShowDialog(new PickerOwner(new WindowInteropHelper(window).Handle)) != Forms.DialogResult.OK) return;
                SetDotColor(Color.FromRgb(picker.Color.R, picker.Color.G, picker.Color.B));
                SaveFromUi();
            }
        }

        private sealed class PickerOwner : Forms.IWin32Window
        {
            public PickerOwner(IntPtr handle) { Handle = handle; }
            public IntPtr Handle { get; private set; }
        }

        private Settings Load()
        {
            try
            {
                if (File.Exists(SettingsFile))
                {
                    Settings saved = json.Deserialize<Settings>(File.ReadAllText(SettingsFile));
                    if (saved != null && saved.Current != null)
                    {
                        if (saved.Latest != null && saved.Latest.Result == "In progress")
                            saved.Latest.Result = "Launcher closed before recording the result";
                        return saved;
                    }
                }
            }
            catch (Exception ex)
            {
                status = "Settings could not be read";
                detail = ex.Message;
            }
            Settings initial = new Settings();
            string pathFile = @"G:\DarlingLucia-v2-play\game-dir.txt";
            if (File.Exists(pathFile))
            {
                string originalPath = File.ReadAllText(pathFile).Trim();
                if (Directory.Exists(originalPath) || File.Exists(originalPath))
                    initial.Game = originalPath;
            }
            return initial;
        }

        private void Save()
        {
            Directory.CreateDirectory(stateDir);
            string temp = SettingsFile + ".tmp";
            File.WriteAllText(temp, json.Serialize(settings));
            if (File.Exists(SettingsFile))
                File.Replace(temp, SettingsFile, null);
            else
                File.Move(temp, SettingsFile);
        }

        private void SaveFromUi()
        {
            try { Save(); }
            catch (Exception ex)
            {
                status = "Settings could not be saved";
                detail = ex.Message;
            }
        }

        private void AddOptions(string name, params string[] pairs)
        {
            ComboBox combo = Find<ComboBox>(name);
            combo.SelectedValuePath = "Tag";
            for (int i = 0; i < pairs.Length; i += 2)
                combo.Items.Add(new ComboBoxItem { Content = pairs[i], Tag = pairs[i + 1] });
        }

        private string Value(string name)
        {
            ComboBoxItem selected = Find<ComboBox>(name).SelectedItem as ComboBoxItem;
            return selected == null ? null : (string)selected.Tag;
        }
        private void SetValue(string name, string value)
        {
            ComboBox combo = Find<ComboBox>(name);
            combo.SelectedValue = value;
            if (combo.SelectedIndex < 0)
                combo.SelectedIndex = 0;
        }

        private void SyncProfile()
        {
            syncing = true;
            Profile profile = settings.Current;
            SetValue("Resolution", profile.Resolution);
            SetValue("Upscaler", profile.Upscaler);
            SetValue("DlssPreset", String.IsNullOrWhiteSpace(profile.DlssPreset) ? "K" : profile.DlssPreset);
            SetValue("DisplayMode", profile.Display);
            SetValue("FrameCap", profile.Cap);
            SetValue("ControlsMode", String.IsNullOrWhiteSpace(profile.Controls) ? "auto" : profile.Controls);
            SetValue("ConsoleProfile", profile.Console);
            SetValue("StreamBudget", String.IsNullOrWhiteSpace(profile.StreamBudget) ? "0" : profile.StreamBudget);
            SetValue("LodScale", String.IsNullOrWhiteSpace(profile.LodScale) ? "default" : profile.LodScale);
            SetValue("TextureDetail", String.IsNullOrWhiteSpace(profile.TextureDetail) ? "default" : profile.TextureDetail);
            SetValue("RecordingWorkers", String.IsNullOrWhiteSpace(profile.RecordingWorkers) ? "default" : profile.RecordingWorkers);
            SetValue("Reverb", String.IsNullOrWhiteSpace(profile.Reverb) ? "default" : profile.Reverb);
            SetValue("FrameGeneration", profile.FrameGeneration);
            SetValue("FgType", String.IsNullOrWhiteSpace(profile.FgType) ? "auto" : profile.FgType);
            Find<CheckBox>("RayTracing").IsChecked = profile.RayTracing;
            Find<CheckBox>("SkipIntro").IsChecked = profile.SkipIntro;
            Find<CheckBox>("DynRes").IsChecked = profile.DynRes;
            Find<CheckBox>("HdrOutput").IsChecked = profile.Hdr;
            Find<CheckBox>("ModMenu").IsChecked = profile.ModMenu;
            syncing = false;
        }

        private void UpdateProfile()
        {
            if (syncing) return;
            settings.Current = new Profile
            {
                Resolution = Value("Resolution"), Upscaler = Value("Upscaler"), DlssPreset = Value("DlssPreset"), Display = Value("DisplayMode"),
                Console = Value("ConsoleProfile"), FrameGeneration = Value("FrameGeneration"), FgType = Value("FgType"),
                StreamBudget = Value("StreamBudget"), LodScale = Value("LodScale"), Controls = Value("ControlsMode"), Cap = Value("FrameCap"),
                TextureDetail = Value("TextureDetail"), RecordingWorkers = Value("RecordingWorkers"), Reverb = Value("Reverb"),
                RayTracing = Find<CheckBox>("RayTracing").IsChecked == true,
                SkipIntro = Find<CheckBox>("SkipIntro").IsChecked == true,
                DynRes = Find<CheckBox>("DynRes").IsChecked == true,
                Hdr = Find<CheckBox>("HdrOutput").IsChecked == true,
                ModMenu = Find<CheckBox>("ModMenu").IsChecked == true
            };
            SaveFromUi();
            Refresh();
        }

        /// <summary>The first-run profile: Low spec up to 18 GB RAM or 8.5 GB VRAM, else Recommended; FSR off NVIDIA.</summary>
        internal static Profile RecommendedInitialProfile(HardwareInfo hw)
        {
            Profile p = new Profile();
            p.RayTracing = false;
            p.FrameGeneration = "off";
            p.DlssPreset = "K";
            if (hw.RamGb <= 18 || hw.VramGb <= 8.5)
            {
                p.Resolution = "720p";
                p.Upscaler = hw.Nvidia ? "performance" : "fsr-performance";
                p.LodScale = "0.5";
                p.TextureDetail = "1 level down";
                p.RecordingWorkers = hw.LogicalCores <= 16 ? "6" : "default";
                p.Reverb = "dry";
                p.StreamBudget = "2048";
            }
            else
            {
                p.Resolution = "1080p";
                p.Upscaler = hw.Nvidia ? "quality" : "fsr-quality";
            }
            return p;
        }

        private static bool IsFsr(string upscaler)
        {
            return upscaler != null && upscaler.StartsWith("fsr-", StringComparison.Ordinal);
        }

        // The render mode without the upscaler's name: fsr-performance and performance are both performance.
        private static string UpscalerMode(string upscaler)
        {
            return IsFsr(upscaler) ? upscaler.Substring(4) : upscaler;
        }

        private void ApplyPreset(string preset)
        {
            Profile p = settings.Current;
            bool dlss = hardware.Nvidia;
            p.Resolution = preset == "recommended" ? "1080p" : "720p";
            p.Upscaler = preset == "dlaa" ? "dlaa" : preset == "lowspec" ? (dlss ? "performance" : "fsr-performance") : (dlss ? "quality" : "fsr-quality");
            p.RayTracing = false;
            p.FrameGeneration = "off";
            bool low = preset == "lowspec";
            p.DlssPreset = "K";
            p.LodScale = low ? "0.5" : "default";
            p.TextureDetail = low ? "1 level down" : "default";
            p.RecordingWorkers = low ? "6" : "default";
            p.Reverb = low ? "dry" : "default";
            p.StreamBudget = low ? "2048" : "0";
            SyncProfile();
            SaveFromUi();
            Refresh();
        }

        private static string CurrentPreset(Profile profile)
        {
            if (profile.RayTracing || profile.FrameGeneration != "off") return "custom";
            string mode = UpscalerMode(profile.Upscaler);
            if (mode == "performance" && profile.Resolution == "720p" && profile.LodScale == "0.5"
                && profile.TextureDetail == "1 level down" && (profile.RecordingWorkers == "6" || profile.RecordingWorkers == "default")
                && profile.Reverb == "dry" && profile.StreamBudget == "2048" && (IsFsr(profile.Upscaler) || profile.DlssPreset == "K")) return "lowspec";
            bool defaultTuning = (String.IsNullOrWhiteSpace(profile.LodScale) || profile.LodScale == "default")
                && (String.IsNullOrWhiteSpace(profile.TextureDetail) || profile.TextureDetail == "default")
                && (String.IsNullOrWhiteSpace(profile.RecordingWorkers) || profile.RecordingWorkers == "default")
                && (String.IsNullOrWhiteSpace(profile.Reverb) || profile.Reverb == "default");
            if (!defaultTuning) return "custom";
            if (mode == "quality" && profile.Resolution == "1080p") return "recommended";
            if (mode == "quality" && profile.Resolution == "720p") return "performance";
            if (profile.Upscaler == "dlaa" && profile.Resolution == "720p") return "dlaa";
            return "custom";
        }

        private void ShowPage(string page)
        {
            bool changed = page != visiblePage;
            visiblePage = page;
            bool drawerOpen = page != "Play";
            Find<ScrollViewer>("PlayPage").Visibility = drawerOpen ? Visibility.Collapsed : Visibility.Visible;
            Find<Border>("Drawer").Visibility = drawerOpen ? Visibility.Visible : Visibility.Collapsed;
            Text("DrawerTitle", drawerOpen ? page : "");
            foreach (string name in new[] { "Play", "Graphics", "Sessions", "Setup" })
            {
                bool selected = name == page;
                if (name != "Play")
                    Find<FrameworkElement>(name + "Page").Visibility = selected ? Visibility.Visible : Visibility.Collapsed;
                Button nav = Button("Nav" + name);
                nav.Background = selected ? (Brush)window.Resources["Raised"] : Brushes.Transparent;
                nav.BorderBrush = selected ? (Brush)window.Resources["Line"] : Brushes.Transparent;
                nav.Foreground = (Brush)window.Resources[selected ? "Accent" : "MutedInk"];
            }
            Refresh();
            UpdateSessionView();
            if (!window.IsVisible || !changed) return;
            if (SystemParameters.ClientAreaAnimation)
                Find<FrameworkElement>(page + "Page").BeginAnimation(UIElement.OpacityProperty,
                    new DoubleAnimation(0.86, 1.0, TimeSpan.FromMilliseconds(110)) { FillBehavior = FillBehavior.Stop });
            if (drawerOpen) Button("CloseDrawer").Focus();
        }

        private void DismissDrawer()
        {
            string previous = visiblePage;
            ShowPage("Play");
            Button("Nav" + previous).Focus();
        }

        private static string UpscalerLabel(string value)
        {
            switch (value)
            {
                case "dlaa": return "DLAA";
                case "fsr-quality": return "AMD FSR 3 Quality";
                case "fsr-balanced": return "AMD FSR 3 Balanced";
                case "fsr-performance": return "AMD FSR 3 Performance";
                case "off": return "Xbox upscaler";
                case "ultra-quality": return "DLSS Ultra Quality";
                case "balanced": return "DLSS Balanced";
                case "performance": return "DLSS Performance";
                case "ultra-performance": return "DLSS Ultra Performance";
                default: return "DLSS Quality";
            }
        }

        private static string Summary(Profile p)
        {
            return p.Resolution.ToUpperInvariant().Replace("P", "p") + "  ·  " + UpscalerLabel(p.Upscaler)
                + "  ·  Ray tracing " + (p.RayTracing ? "on" : "off");
        }

        private static double RenderScale(string upscaler)
        {
            switch (upscaler)
            {
                case "dlaa": return 1;
                case "ultra-quality": return .77;
                case "balanced": case "fsr-balanced": return .58;
                case "performance": case "fsr-performance": return .5;
                case "ultra-performance": return 1.0 / 3;
                default: return 2.0 / 3;
            }
        }

        private static string RenderEstimate(Profile p)
        {
            if (p.Upscaler == "off")
                return "Uses the title’s Xbox upscaler. This path has produced a black screen on this installation.";
            int width, height;
            switch (p.Resolution)
            {
                case "720p": width = 1280; height = 720; break;
                case "936p": width = 1664; height = 936; break;
                case "1440p": width = 2560; height = 1440; break;
                case "3440x1440": width = 3440; height = 1440; break;
                case "4k": width = 3840; height = 2160; break;
                default: width = 1920; height = 1080; break;
            }
            double scale = RenderScale(p.Upscaler);
            return String.Format(CultureInfo.InvariantCulture,
                "Render {0} × {1}\nOutput {2} × {3}", (int)Math.Round(width * scale), (int)Math.Round(height * scale), width, height);
        }

        private string SetupIssue()
        {
            if (!File.Exists(ActiveRuntime)) return settings.UseTestMenu ?
                "The test mod menu runtime is missing. Check the Mod Menu Test folder or disable it in Setup." :
                "Choose a valid DarlingLucia runtime in Setup.";
            if (!File.Exists(Path.Combine(Path.GetDirectoryName(ActiveRuntime), "D3D12", "D3D12Core.dll")))
                return "D3D12Core.dll is missing beside the selected runtime.";
            if (!Directory.Exists(settings.Game) && !File.Exists(settings.Game)) return "Choose your game location in Setup.";
            return null;
        }

        private void Refresh()
        {
            string problem = SetupIssue();
            string game = Path.GetFileName((settings.Game ?? "").TrimEnd('\\', '/'));
            Text("TitleText", String.IsNullOrWhiteSpace(game) ? "Select a game" : Path.GetFileNameWithoutExtension(game));
            Profile profile = settings.Current;
            Text("ConsoleSummary", profile.Console == "series-s" ? "Xbox Series S profile" : "Xbox Series X profile");
            Text("OutputValue", profile.Resolution == "4k" ? "4K" : profile.Resolution);
            Text("UpscalerValue", UpscalerLabel(profile.Upscaler));
            Text("RayTracingValue", profile.RayTracing ? "On" : "Off");
            Text("FrameCapValue", profile.Cap == "0" ? "Game default" : profile.Cap + " FPS");
            Text("RenderDetail", RenderEstimate(profile));
            string preset = CurrentPreset(profile);
            syncingQuickPreset = true;
            SetValue("QuickProfile", preset);
            syncingQuickPreset = false;
            StylePreset("Recommended", preset == "recommended");
            StylePreset("Performance", preset == "performance");
            StylePreset("Native720", preset == "dlaa");
            double scale = RenderScale(profile.Upscaler);
            double pixelPercent = Math.Round(scale * scale * 100);
            Find<StackPanel>("PixelLoad").Visibility = profile.Upscaler == "off" ? Visibility.Collapsed : Visibility.Visible;
            Text("PixelLoadLabel", pixelPercent.ToString("0") + "% of output pixels rendered");
            Find<ProgressBar>("PixelLoadBar").Value = pixelPercent;
            Text("SetupDetail", "Saves, cache, and logs are stored in " + stateDir + ".");
            Text("HardwareDetail", hardware.Summary());
            Text("ControllerDetail", ControllerLine(ActiveRuntime));
            Text("Footer", settings.UseTestMenu ? "Aile test runtime" : "DarlingLucia v2 runtime");
            Text("StatusText", problem != null ? "Setup required" : status ?? "Ready to play");
            string explanation = problem ?? detail;
            if (explanation == null && process == null && IsShaderCacheCold(stateDir)) explanation = ColdNotice;
            Text("StatusDetail", explanation ?? "");
            Find<TextBlock>("StatusDetail").Visibility = explanation == null ? Visibility.Collapsed : Visibility.Visible;
            Brush statusColor = (Brush)window.Resources[problem != null || status == "Launch failed" ||
                (status != null && status.StartsWith("Exited with code", StringComparison.Ordinal)) ? "Warning" : "Ready"];
            Find<TextBlock>("StatusText").Foreground = statusColor;
            Find<System.Windows.Shapes.Ellipse>("StatusDot").Fill = statusColor;
            Find<AccessText>("PlayLabel").Text = process == null ? "_Play" : "Running";
            Button("PlayButton").IsEnabled = process == null && problem == null;
            Button("ConfirmButton").IsEnabled = process != null && hasGameplay && !confirmed;
            Button("ConfirmButton").Visibility = Button("ConfirmButton").IsEnabled ? Visibility.Visible : Visibility.Collapsed;
            Button("RetryButton").IsEnabled = process == null && problem == null && settings.Working != null;
            Button("RetryButton").Visibility = Button("RetryButton").IsEnabled ? Visibility.Visible : Visibility.Collapsed;
            Button("RetryButton").ToolTip = settings.Working == null ? "Mark a visible launch as working to save a recovery profile." : Summary(settings.Working);
            Button("ViewSession").IsEnabled = settings.Latest != null;
            Button("ViewSession").Visibility = Button("ViewSession").IsEnabled ? Visibility.Visible : Visibility.Collapsed;
            Button("CopyReport").IsEnabled = LatestGameLog() != null;
            RefreshSession();
        }

        private void StylePreset(string name, bool selected)
        {
            Button button = Button(name);
            button.BorderBrush = (Brush)window.Resources[selected ? "Accent" : "Line"];
            button.Foreground = (Brush)window.Resources[selected ? "Accent" : "Ink"];
            button.Background = selected ? (Brush)new BrushConverter().ConvertFromString("#2D2540") : Brushes.Transparent;
        }

        private static string Quote(string arg)
        {
            if (arg.Length > 0 && arg.All(c => !Char.IsWhiteSpace(c) && c != '"')) return arg;
            string escaped = Regex.Replace(arg, @"(\\*)""", match =>
                new String('\\', match.Groups[1].Length * 2 + 1) + "\"");
            return "\"" + Regex.Replace(escaped, @"\\+$", match => match.Value + match.Value) + "\"";
        }

        private ProcessStartInfo StartInfo(Profile p, bool preloadOnly = false)
        {
            bool executable = File.Exists(settings.Game);
            List<string> args = new List<string> { "play" };
            if (executable) args.Add(settings.Game);
            if (p.Console == "series-s") args.Add("--series-s");
            bool fsr = IsFsr(p.Upscaler);
            string upscalerArg = UpscalerMode(p.Upscaler);
            args.AddRange(new[] { "--res", p.Resolution, "--dlss", upscalerArg, "--framegen", p.FrameGeneration });
            if (p.FrameGeneration != "off" && !String.IsNullOrWhiteSpace(p.FgType) && p.FgType != "auto")
                args.AddRange(new[] { "--fg-type", p.FgType });
            if (fsr) args.AddRange(new[] { "--set", "LARP_UPSCALER=fsr" });
            else if (p.Upscaler != "off" && !String.IsNullOrWhiteSpace(p.DlssPreset))
                args.AddRange(new[] { "--set", "LARP_DLSS_PRESET=" + p.DlssPreset });
            if (p.Cap != "0") args.AddRange(new[] { "--fps", p.Cap });
            if (!String.IsNullOrWhiteSpace(p.StreamBudget) && p.StreamBudget != "0")
                args.AddRange(new[] { "--stream-budget", p.StreamBudget });
            if (!String.IsNullOrWhiteSpace(p.LodScale) && p.LodScale != "default")
                args.AddRange(new[] { "--set", "LARP_LOD_SCALE=" + p.LodScale });
            if (!String.IsNullOrWhiteSpace(p.TextureDetail) && p.TextureDetail != "default")
                args.AddRange(new[] { "--set", "LARP_TEXTURE_DETAIL=" + p.TextureDetail });
            if (!String.IsNullOrWhiteSpace(p.RecordingWorkers) && p.RecordingWorkers != "default")
                args.AddRange(new[] { "--set", "LARP_SUBRENDER_WORKERS=" + p.RecordingWorkers });
            if (p.Reverb == "dry") args.AddRange(new[] { "--set", "LARP_DSP_CONVOLVE=dry" });
            if (!String.IsNullOrWhiteSpace(p.Display)) args.AddRange(new[] { "--set", "LARP_DISPLAY_MODE=" + p.Display });
            if (!String.IsNullOrWhiteSpace(p.Controls) && p.Controls != "auto")
                args.AddRange(new[] { "--set", "LARP_CONTROLS=" + p.Controls });
            if (!p.RayTracing) args.AddRange(new[] { "--set", "LARP_HW_RT=0" });
            if (p.SkipIntro) args.AddRange(new[] { "--set", "LARP_SKIP_INTRO=1" });
            if (p.DynRes) args.AddRange(new[] { "--set", "LARP_DYNRES=1" });
            if (p.Hdr) args.AddRange(new[] { "--set", "LARP_HDR=1" });
            if (preloadOnly) args.Add("--preload");
            ProcessStartInfo info = new ProcessStartInfo
            {
                FileName = ActiveRuntime,
                WorkingDirectory = Path.GetDirectoryName(ActiveRuntime),
                Arguments = String.Join(" ", args.Select(Quote)),
                UseShellExecute = false, CreateNoWindow = true, RedirectStandardOutput = true, RedirectStandardError = true
            };
            info.EnvironmentVariables["LARP_GAME_DIR"] = executable ? Path.GetDirectoryName(settings.Game) : settings.Game;
            info.EnvironmentVariables["LARP_CACHE_DIR"] = Path.Combine(stateDir, "cache");
            info.EnvironmentVariables["LARP_DATA_DIR"] = Path.Combine(stateDir, "data");
            info.EnvironmentVariables["LARP_CONTROLS_INI"] = Path.Combine(stateDir, "data", "controls.ini");
            info.EnvironmentVariables["VICTORY_CACHE_DIR"] = info.EnvironmentVariables["LARP_CACHE_DIR"];
            info.EnvironmentVariables["VICTORY_DATA_DIR"] = info.EnvironmentVariables["LARP_DATA_DIR"];
            if (!settings.AllowNativeMods) info.EnvironmentVariables["LARP_NO_MODS"] = "1";
            info.EnvironmentVariables["DARLINGLUCIA_MOD_MENU"] = (p.ModMenu || settings.UseTestMenu) && p.ModMenu ? "1" : "0";
            return info;
        }

        private void Start(Profile profile, bool preloadOnly = false)
        {
            if (process != null || profile == null || SetupIssue() != null) return;
            if (!preloadOnly && hardware != null && hardware.Nvidia && !settings.SkipNvHeapPrompt && IsNvShaderHeapUnset())
            {
                int mb = RecommendedNvHeapMb();
                MessageBoxResult choice = MessageBox.Show(window,
                    "NVIDIA's default 512 MiB shader heap causes frequent 0x887A0005 GPU crashes after 5-20 minutes.\n\n" +
                    "Apply the one-time NVIDIA Shader Heap fix (" + mb.ToString(CultureInfo.InvariantCulture) + " MiB, requires Administrator permission) before launching?\n\n" +
                    "Yes: Apply fix now, then launch\nNo: Launch anyway and don't ask again",
                    window.Title, MessageBoxButton.YesNoCancel, MessageBoxImage.Warning);
                if (choice == MessageBoxResult.Cancel) return;
                if (choice == MessageBoxResult.Yes)
                {
                    if (!ApplyNvProfileElevatedSync()) return;
                }
                else
                {
                    settings.SkipNvHeapPrompt = true;
                    Save();
                }
            }
            if (!preloadOnly && profile.Upscaler == "off" && MessageBox.Show(window,
                "The Xbox upscaler has produced a black screen on this installation. Launch with it anyway?",
                window.Title, MessageBoxButton.YesNo, MessageBoxImage.Warning) != MessageBoxResult.Yes) return;

            Process child = null;
            try
            {
                ProcessStartInfo info = StartInfo(profile, preloadOnly);
                foreach (string key in new[] { "LARP_CACHE_DIR", "LARP_DATA_DIR" })
                    Directory.CreateDirectory(info.EnvironmentVariables[key]);
                if (settings.UseTestMenu)
                {
                    string sample = Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "Mod Menu Test", "mod-menu-presets.ini");
                    string presets = Path.Combine(info.EnvironmentVariables["LARP_DATA_DIR"], "mod-menu-presets.ini");
                    if (!File.Exists(presets) && File.Exists(sample)) File.Copy(sample, presets);
                }
                Directory.CreateDirectory(LogFolder);
                string logName = DateTime.Now.ToString("yyyy-MM-dd_HH-mm-ss-fff", CultureInfo.InvariantCulture) + ".log";
                log = new StreamWriter(Path.Combine(LogFolder, logName), false, Encoding.UTF8) { AutoFlush = true };
                recentLines.Clear();
                fpsSum = 0;
                fpsSamples = 0;
                hasGameplay = false;
                confirmed = false;
                nvHeapWarned = false;
                deviceRemoved = false;
                launchedProfile = profile.Copy();
                settings.Latest = new Session
                {
                    Date = DateTime.Now.ToString("g", CultureInfo.CurrentCulture),
                    LogName = logName, Profile = Summary(profile), Result = "In progress", Launched = profile.Copy()
                };
                Save();
                child = new Process { StartInfo = info };
                child.OutputDataReceived += delegate(object s, DataReceivedEventArgs e) { QueueLine(child, e.Data); };
                child.ErrorDataReceived += delegate(object s, DataReceivedEventArgs e) { QueueLine(child, e.Data); };
                child.Exited += delegate { System.Threading.ThreadPool.QueueUserWorkItem(delegate
                {
                    try
                    {
                        child.WaitForExit();
                        int code = child.ExitCode;
                        window.Dispatcher.BeginInvoke(new Action(delegate { End(child, code); }));
                    }
                    catch (InvalidOperationException) { }
                }); };
                process = child;
                status = "Starting game";
                detail = "First launch may spend extra time building a separate shader cache.";
                child.Start();
                child.BeginOutputReadLine();
                child.BeginErrorReadLine();
                child.EnableRaisingEvents = true;
                timer.Start();
            }
            catch (Exception ex)
            {
                process = null;
                if (child != null) child.Dispose();
                if (log != null) { log.Dispose(); log = null; }
                status = "Launch failed";
                detail = ex.Message;
                if (settings.Latest != null && settings.Latest.Result == "In progress")
                    settings.Latest.Result = "Launch failed";
            }
            Refresh();
        }

        private void QueueLine(Process child, string line)
        {
            if (line == null) return;
            window.Dispatcher.BeginInvoke(new Action(delegate
            {
                if (child == process) ReceiveLine(line);
            }));
        }

        private void ReceiveLine(string line)
        {
            try { if (log != null) log.WriteLine(line); }
            catch (IOException) { detail = "The launcher could not write to the session log."; }
            recentLines.Add(line);
            if (recentLines.Count > 300) recentLines.RemoveAt(0);
            if (line.IndexOf("NVIDIA shader heap is not set", StringComparison.OrdinalIgnoreCase) >= 0)
                nvHeapWarned = true;
            if (line.IndexOf("0x887A0005", StringComparison.OrdinalIgnoreCase) >= 0 ||
                line.IndexOf("host GPU device removed", StringComparison.OrdinalIgnoreCase) >= 0)
                deviceRemoved = true;

            Match match = FpsLine.Match(line);
            int draws;
            double fps;
            if (match.Success &&
                Int32.TryParse(match.Groups[2].Value, NumberStyles.AllowThousands, CultureInfo.InvariantCulture, out draws) &&
                draws >= 1000 && Double.TryParse(match.Groups[1].Value, NumberStyles.Float, CultureInfo.InvariantCulture, out fps))
            {
                fpsSum += fps;
                fpsSamples++;
                if (!hasGameplay)
                {
                    hasGameplay = true;
                    status = "Game is rendering";
                    detail = "If you can see and control the game, mark this launch as working.";
                    Refresh();
                }
            }
            else if (!hasGameplay && line.IndexOf("swap chain: presenting", StringComparison.OrdinalIgnoreCase) >= 0)
            {
                status = "Game window opened";
                detail = "Waiting for gameplay. A window alone doesn’t confirm the picture is visible.";
                Refresh();
            }
        }

        private void Confirm()
        {
            if (process == null || !hasGameplay || confirmed) return;
            confirmed = true;
            settings.Working = launchedProfile.Copy();
            status = "Launch confirmed";
            detail = "This graphics profile is saved for recovery.";
            SaveFromUi();
            Refresh();
        }

        private void End(Process child, int code)
        {
            if (child != process) return;
            log.Dispose();
            log = null;
            child.Dispose();
            process = null;
            timer.Stop();
            settings.Latest.FpsSamples = fpsSamples;
            settings.Latest.AverageFps = fpsSamples == 0 ? 0 : fpsSum / fpsSamples;
            settings.Latest.Result = deviceRemoved ? "GPU reset (0x887A0005)" :
                code != 0 ? "Exited with code " + code :
                confirmed ? "Working launch confirmed" : "Exited without a confirmed picture";
            status = settings.Latest.Result;
            detail = deviceRemoved ?
                (nvHeapWarned ? "NVIDIA shader heap is at default 512 MiB — apply the NVIDIA profile fix." : "GPU device removed (TDR). Check drivers, overlays, or test with RT off.") :
                code == 0 ? "See the session log for startup details." : "View the log or retry your last working profile.";
            bool hadDeviceRemoved = deviceRemoved;
            bool hadNvHeapWarn = nvHeapWarned;
            SaveFromUi();
            Refresh();
            UpdateSessionView();
            if (hadDeviceRemoved)
            {
                if (hadNvHeapWarn)
                {
                    int mb = RecommendedNvHeapMb();
                    if (MessageBox.Show(window,
                        "The game crashed with GPU Device Removed (0x887A0005).\n\n" +
                        "Your NVIDIA shader heap is still at the 512 MiB driver default, which is the most common cause of 0x887A0005 crashes after 15-30 minutes.\n\n" +
                        "Apply the NVIDIA Shader Heap fix (" + mb.ToString(CultureInfo.InvariantCulture) + " MiB, requires Administrator permission) now?",
                        window.Title, MessageBoxButton.YesNo, MessageBoxImage.Warning) == MessageBoxResult.Yes)
                    {
                        ApplyNvProfileElevated();
                    }
                }
                else
                {
                    MessageBox.Show(window,
                        "The game stopped with GPU Device Removed (0x887A0005 / TDR).\n\n" +
                        "Try:\n" +
                        "- Updating to DarlingLucia v2.1.2+ (includes RT-ON & descriptor crash fixes)\n" +
                        "- Updating NVIDIA/AMD GPU drivers and disabling GPU overclocks or overlays\n" +
                        "- Testing with Ray Tracing off if you have an 8 GB card",
                        window.Title, MessageBoxButton.OK, MessageBoxImage.Warning);
                }
            }
        }

        private void RefreshSession()
        {
            Session latest = settings.Latest;
            Find<TextBox>("LogText").Visibility = latest == null ? Visibility.Collapsed : Visibility.Visible;
            Find<TextBlock>("SessionDetail").Visibility = latest == null ? Visibility.Collapsed : Visibility.Visible;
            if (latest == null)
            {
                Text("SessionHead", "No sessions yet");
                Text("SessionDetail", "");
                Text("SessionMeta", "Your session log appears here after you play.");
                return;
            }
            int samples = process == null ? latest.FpsSamples : fpsSamples;
            double fps = process == null ? latest.AverageFps : (fpsSamples == 0 ? 0 : fpsSum / fpsSamples);
            Text("SessionHead", samples > 0 ? fps.ToString("0.0", CultureInfo.CurrentCulture) + " FPS" : latest.Result);
            Text("SessionDetail", latest.Profile + Environment.NewLine + (samples > 0 ? "Mean of logged gameplay FPS samples" : latest.Date));
            Text("SessionMeta", latest.Date + "   ·   " + latest.Result);
        }

        private void UpdateSessionView()
        {
            RefreshSession();
            if (visiblePage != "Sessions") return;
            TextBox box = Find<TextBox>("LogText");
            string lines = String.Join(Environment.NewLine, recentLines);
            if (box.Text == lines) return;
            box.Text = lines;
            box.ScrollToEnd();
        }

        private void RestoreTail()
        {
            if (settings.Latest == null || String.IsNullOrEmpty(settings.Latest.LogName)) return;
            string path = Path.Combine(LogFolder, Path.GetFileName(settings.Latest.LogName));
            if (!File.Exists(path)) return;
            Queue<string> tail = new Queue<string>();
            foreach (string line in File.ReadLines(path))
            {
                tail.Enqueue(line);
                if (tail.Count > 300) tail.Dequeue();
            }
            recentLines.AddRange(tail);
        }

        private void BrowseRuntime()
        {
            OpenFileDialog picker = new OpenFileDialog { Title = "Select DarlingLucia.exe", Filter = "Executable (*.exe)|*.exe" };
            if (picker.ShowDialog(window) == true)
                Find<TextBox>("RuntimePath").Text = picker.FileName;
        }

        private void BrowseGame()
        {
            using (Forms.FolderBrowserDialog picker = new Forms.FolderBrowserDialog { Description = "Select the game folder", ShowNewFolderButton = false })
            {
                if (picker.ShowDialog() == Forms.DialogResult.OK)
                    Find<TextBox>("GamePath").Text = picker.SelectedPath;
            }
        }

        private void SaveLocations()
        {
            string runtime = Find<TextBox>("RuntimePath").Text.Trim().Trim('"');
            string game = Find<TextBox>("GamePath").Text.Trim().Trim('"');
            bool useTestMenu = Find<CheckBox>("UseTestMenu").IsChecked == true;
            if ((!useTestMenu && !File.Exists(runtime)) || (!Directory.Exists(game) && !File.Exists(game)))
            {
                MessageBox.Show(window, "Select an existing runtime executable and game location.", window.Title,
                    MessageBoxButton.OK, MessageBoxImage.Information);
                return;
            }
            if (!String.IsNullOrWhiteSpace(runtime)) settings.Runtime = Path.GetFullPath(runtime);
            settings.Game = Path.GetFullPath(game);
            settings.UseTestMenu = useTestMenu;
            settings.AllowNativeMods = Find<CheckBox>("AllowNativeMods").IsChecked == true;
            status = null;
            detail = null;
            SaveFromUi();
            ShowPage("Play");
        }

        private int RecommendedNvHeapMb()
        {
            return (hardware != null && hardware.RamGb >= 24.0) ? 2048 : 1024;
        }

        private bool IsNvShaderHeapUnset()
        {
            if (!File.Exists(ActiveRuntime)) return false;
            try
            {
                ProcessStartInfo info = new ProcessStartInfo
                {
                    FileName = ActiveRuntime,
                    WorkingDirectory = Path.GetDirectoryName(ActiveRuntime),
                    Arguments = "nv-profile",
                    UseShellExecute = false,
                    CreateNoWindow = true,
                    RedirectStandardOutput = true,
                    RedirectStandardError = true
                };
                using (Process probe = Process.Start(info))
                {
                    if (probe == null) return false;
                    string stdout = probe.StandardOutput.ReadToEnd();
                    string stderr = probe.StandardError.ReadToEnd();
                    probe.WaitForExit(3000);
                    string combined = (stdout ?? "") + "\n" + (stderr ?? "");
                    return combined.IndexOf("shader heap not set", StringComparison.OrdinalIgnoreCase) >= 0;
                }
            }
            catch (Exception) { return false; }
        }

        private bool ApplyNvProfileElevatedSync()
        {
            if (!File.Exists(ActiveRuntime)) return false;
            int mb = RecommendedNvHeapMb();
            try
            {
                ProcessStartInfo info = new ProcessStartInfo
                {
                    FileName = ActiveRuntime,
                    WorkingDirectory = Path.GetDirectoryName(ActiveRuntime),
                    Arguments = "nv-profile --mb " + mb.ToString(CultureInfo.InvariantCulture),
                    UseShellExecute = true,
                    Verb = "runas"
                };
                using (Process elevated = Process.Start(info))
                {
                    if (elevated == null) return false;
                    elevated.WaitForExit();
                    if (elevated.ExitCode == 0)
                    {
                        status = "NVIDIA shader heap set to " + mb.ToString(CultureInfo.InvariantCulture) + " MiB";
                        detail = "Starting game with raised NVIDIA shader heap.";
                        Refresh();
                        return true;
                    }
                    MessageBox.Show(window,
                        "Applying the NVIDIA shader heap exited with code " + elevated.ExitCode.ToString(CultureInfo.InvariantCulture) + ". You can retry from Setup -> Apply NVIDIA profile.",
                        window.Title, MessageBoxButton.OK, MessageBoxImage.Warning);
                    return false;
                }
            }
            catch (System.ComponentModel.Win32Exception ex)
            {
                if (ex.NativeErrorCode != 1223)
                    MessageBox.Show(window, "Could not apply NVIDIA profile: " + ex.Message, window.Title, MessageBoxButton.OK, MessageBoxImage.Warning);
                return false;
            }
            catch (Exception ex)
            {
                MessageBox.Show(window, "Could not apply NVIDIA profile: " + ex.Message, window.Title, MessageBoxButton.OK, MessageBoxImage.Warning);
                return false;
            }
        }

        private void ApplyNvProfileElevated()
        {
            if (process != null) return;
            if (!File.Exists(ActiveRuntime))
            {
                MessageBox.Show(window, "Select a valid DarlingLucia runtime first.", window.Title, MessageBoxButton.OK, MessageBoxImage.Information);
                return;
            }
            int mb = RecommendedNvHeapMb();
            try
            {
                ProcessStartInfo info = new ProcessStartInfo
                {
                    FileName = ActiveRuntime,
                    WorkingDirectory = Path.GetDirectoryName(ActiveRuntime),
                    Arguments = "nv-profile --mb " + mb.ToString(CultureInfo.InvariantCulture),
                    UseShellExecute = true,
                    Verb = "runas"
                };
                status = "Applying NVIDIA profile (" + mb.ToString(CultureInfo.InvariantCulture) + " MiB)...";
                detail = "Approve the Administrator prompt to raise the NVIDIA shader heap.";
                Refresh();
                Process elevated = Process.Start(info);
                if (elevated == null)
                {
                    status = "Apply NVIDIA profile failed";
                    detail = "Could not start the elevated helper.";
                    Refresh();
                    return;
                }
                System.Threading.ThreadPool.QueueUserWorkItem(delegate
                {
                    int exitCode = -1;
                    try
                    {
                        elevated.WaitForExit();
                        exitCode = elevated.ExitCode;
                    }
                    catch (Exception) { }
                    finally { elevated.Dispose(); }
                    window.Dispatcher.BeginInvoke(new Action(delegate
                    {
                        if (exitCode == 0)
                        {
                            status = "NVIDIA shader heap set to " + mb.ToString(CultureInfo.InvariantCulture) + " MiB";
                            detail = "Restart the game for the raised shader heap to take effect.";
                            MessageBox.Show(window,
                                "NVIDIA shader heap set to " + mb.ToString(CultureInfo.InvariantCulture) + " MiB.\n\nStart the game again for it to apply.",
                                window.Title, MessageBoxButton.OK, MessageBoxImage.Information);
                        }
                        else
                        {
                            status = "Apply NVIDIA profile failed";
                            detail = "Exited with code " + exitCode.ToString(CultureInfo.InvariantCulture) + ".";
                        }
                        Refresh();
                    }));
                });
            }
            catch (System.ComponentModel.Win32Exception ex)
            {
                status = ex.NativeErrorCode == 1223 ? "NVIDIA profile cancelled" : "Apply NVIDIA profile failed";
                detail = ex.NativeErrorCode == 1223 ? "Administrator permission is required to raise the NVIDIA shader heap." : ex.Message;
                Refresh();
            }
            catch (Exception ex)
            {
                status = "Apply NVIDIA profile failed";
                detail = ex.Message;
                Refresh();
            }
        }

        private void RunTool(string label, params string[] toolArgs)
        {
            if (process != null) return;
            if (!File.Exists(ActiveRuntime))
            {
                MessageBox.Show(window, "Select a valid DarlingLucia runtime first.", window.Title, MessageBoxButton.OK, MessageBoxImage.Information);
                return;
            }
            Process child = null;
            try
            {
                ProcessStartInfo info = new ProcessStartInfo
                {
                    FileName = ActiveRuntime,
                    WorkingDirectory = Path.GetDirectoryName(ActiveRuntime),
                    Arguments = String.Join(" ", toolArgs.Select(Quote)),
                    UseShellExecute = false, CreateNoWindow = true, RedirectStandardOutput = true, RedirectStandardError = true
                };
                info.EnvironmentVariables["LARP_CACHE_DIR"] = Path.Combine(stateDir, "Cache");
                info.EnvironmentVariables["LARP_DATA_DIR"] = Path.Combine(stateDir, "Data");
                info.EnvironmentVariables["LOCALAPPDATA"] = Path.Combine(stateDir, "Runtime");
                info.EnvironmentVariables["VICTORY_HOME"] = Path.Combine(stateDir, "Runtime", "victory");
                Directory.CreateDirectory(LogFolder);
                string logName = DateTime.Now.ToString("yyyy-MM-dd_HH-mm-ss-fff", CultureInfo.InvariantCulture) + "-tool.log";
                log = new StreamWriter(Path.Combine(LogFolder, logName), false, Encoding.UTF8) { AutoFlush = true };
                recentLines.Clear();
                fpsSum = 0; fpsSamples = 0; hasGameplay = false; confirmed = false;
                launchedProfile = settings.Current.Copy();
                settings.Latest = new Session
                {
                    Date = DateTime.Now.ToString("g", CultureInfo.CurrentCulture),
                    LogName = logName, Profile = label, Result = "In progress"
                };
                Save();
                child = new Process { StartInfo = info };
                child.OutputDataReceived += delegate(object s, DataReceivedEventArgs e) { QueueLine(child, e.Data); };
                child.ErrorDataReceived += delegate(object s, DataReceivedEventArgs e) { QueueLine(child, e.Data); };
                child.Exited += delegate { System.Threading.ThreadPool.QueueUserWorkItem(delegate
                {
                    try
                    {
                        child.WaitForExit();
                        int code = child.ExitCode;
                        window.Dispatcher.BeginInvoke(new Action(delegate { End(child, code); }));
                    }
                    catch (InvalidOperationException) { }
                }); };
                process = child;
                status = "Running " + label;
                detail = "Live output is streaming in Sessions.";
                child.EnableRaisingEvents = true;
                child.Start();
                child.BeginOutputReadLine();
                child.BeginErrorReadLine();
                timer.Start();
                ShowPage("Sessions");
            }
            catch (Exception ex)
            {
                if (child != null) child.Dispose();
                if (log != null) { log.Dispose(); log = null; }
                process = null;
                status = label + " failed";
                detail = ex.Message;
                Refresh();
            }
        }

        /// <summary>Whether this launcher's pipeline cache is missing or nearly empty (a first run compiles shaders).</summary>
        internal static bool IsShaderCacheCold(string state)
        {
            string pipelines = Path.Combine(state, "cache", "pipelines");
            if (!Directory.Exists(pipelines)) return true;
            try { return Directory.EnumerateFiles(pipelines, "*", SearchOption.AllDirectories).Take(10).Count() < 10; }
            catch (IOException) { return false; }
            catch (UnauthorizedAccessException) { return false; }
        }

        internal static string ControllerLine(string runtime)
        {
            string folder = null;
            try { if (!String.IsNullOrWhiteSpace(runtime)) folder = Path.GetDirectoryName(runtime); }
            catch (ArgumentException) { }
            if (folder != null && File.Exists(Path.Combine(folder, "SDL3.dll")))
                return "Controllers: XInput + SDL3 ready (Xbox, DualSense, DualShock 4).";
            return "Controllers: XInput ready (Xbox). Optional: place SDL3.dll in bin\\ for DualSense / DualShock 4.";
        }

        // The newest launcher session log (named by its start time); tool logs and other files are left out.
        private string LatestGameLog()
        {
            try
            {
                if (!Directory.Exists(LogFolder)) return null;
                return Directory.EnumerateFiles(LogFolder, "*.log")
                    .Where(path => SessionLogName.IsMatch(Path.GetFileName(path)))
                    .OrderByDescending(path => Path.GetFileName(path), StringComparer.Ordinal)
                    .FirstOrDefault();
            }
            catch (IOException) { return null; }
            catch (UnauthorizedAccessException) { return null; }
        }

        private string LatestReport()
        {
            string path = LatestGameLog();
            if (path == null) return null;
            string content;
            using (FileStream stream = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete))
            using (StreamReader reader = new StreamReader(stream))
                content = reader.ReadToEnd();
            string name = Path.GetFileName(path);
            Profile profile = settings.Latest != null && settings.Latest.Launched != null &&
                String.Equals(settings.Latest.LogName, name, StringComparison.OrdinalIgnoreCase) ? settings.Latest.Launched : settings.Current;
            return FormatBenchmarkReport(content, profile, hardware, name);
        }

        private void CopyBenchmarkReport()
        {
            try
            {
                string report = LatestReport();
                if (report == null)
                {
                    Text("SessionMeta", "No session log to report yet.");
                    return;
                }
                Clipboard.SetText(report);
                Text("SessionMeta", "Benchmark report copied to clipboard.");
            }
            catch (Exception ex)
            {
                Text("SessionMeta", "The benchmark report could not be copied: " + ex.Message);
            }
        }

        private static string PresetLabel(string preset)
        {
            switch (preset)
            {
                case "recommended": return "Recommended";
                case "performance": return "Performance";
                case "dlaa": return "720p DLAA";
                case "lowspec": return "Low spec";
                default: return "Custom";
            }
        }

        private static string Or(string value, string fallback)
        {
            return String.IsNullOrWhiteSpace(value) || value == "default" ? fallback : value;
        }

        private static double Median(List<double> sorted)
        {
            return sorted[sorted.Count / 2];
        }

        /// <summary>
        /// A short Markdown report for testers: hardware, settings, and gameplay windows (over 1,500 draws a
        /// frame) of a session log. Holds no file paths.
        /// </summary>
        internal static string FormatBenchmarkReport(string logContent, Profile profile, HardwareInfo hw, string logName)
        {
            CultureInfo inv = CultureInfo.InvariantCulture;
            List<double> fps = new List<double>();
            List<double> draws = new List<double>();
            int compiling = 0;
            int peakCard = 0;
            int peakAny = 0;
            string version = null;
            foreach (string line in (logContent ?? "").Split('\n'))
            {
                Match m = ReportLine.Match(line);
                int value;
                if (m.Success)
                {
                    double rate;
                    if (Int32.TryParse(m.Groups[4].Value, NumberStyles.AllowThousands, inv, out value) && value > 1500 &&
                        Double.TryParse(m.Groups[1].Value, NumberStyles.Float, inv, out rate))
                    {
                        fps.Add(rate);
                        draws.Add(value);
                        Match made = BeingMade.Match(line);
                        int count;
                        if (made.Success && Int32.TryParse(made.Groups[1].Value, NumberStyles.Integer, inv, out count) && count > 0)
                            compiling++;
                    }
                }
                Match card = CardMemory.Match(line);
                if (card.Success && Int32.TryParse(card.Groups[1].Value, NumberStyles.Integer, inv, out value))
                    peakCard = Math.Max(peakCard, value);
                foreach (Match any in AnyMemory.Matches(line))
                    if (Int32.TryParse(any.Groups[1].Value, NumberStyles.Integer, inv, out value))
                        peakAny = Math.Max(peakAny, value);
                if (version == null)
                {
                    Match v = VersionLine.Match(line);
                    if (v.Success) version = v.Groups[1].Value;
                }
            }
            Profile p = profile ?? new Profile();
            string upscaler = UpscalerLabel(p.Upscaler);
            if (!IsFsr(p.Upscaler) && p.Upscaler != "off" && !String.IsNullOrWhiteSpace(p.DlssPreset))
                upscaler += " (Preset " + p.DlssPreset + ")";
            string lod = Or(p.LodScale, "game default");
            double lodValue;
            if (Double.TryParse(lod, NumberStyles.Float, inv, out lodValue)) lod = Math.Round(lodValue * 100).ToString("0", inv) + "%";
            string pool = Or(p.StreamBudget, "0");
            StringBuilder text = new StringBuilder();
            text.Append("**DarlingLucia v2 Test Report**\n");
            text.Append("- Hardware: " + hw.Line() + "\n");
            if (version != null) text.Append("- Build: " + version + "\n");
            text.Append("- Preset / Settings: " + PresetLabel(CurrentPreset(p)) + " (" + (p.Resolution ?? "?") + ", " + upscaler
                + ", LOD " + lod + ", Textures " + Or(p.TextureDetail, "game default") + ", Workers " + Or(p.RecordingWorkers, "default")
                + ", Reverb " + (p.Reverb == "dry" ? "dry" : "on") + ", Pool " + (pool == "0" ? "auto" : pool + " MiB")
                + ", RT " + (p.RayTracing ? "On" : "Off")
                + (String.IsNullOrWhiteSpace(p.FrameGeneration) || p.FrameGeneration == "off" ? "" : ", FG " + p.FrameGeneration) + ")\n");
            if (fps.Count == 0)
            {
                text.Append("- Gameplay: No gameplay windows recorded (>1500 draws).\n");
            }
            else
            {
                List<double> sortedFps = fps.OrderBy(x => x).ToList();
                List<double> sortedDraws = draws.OrderBy(x => x).ToList();
                int peak = peakCard > 0 ? peakCard : peakAny;
                text.Append(String.Format(inv, "- Gameplay ({0} windows): **{1:0.0} FPS** median ({2:0.0} mean / {3:0.0} max) \u00B7 **{4:N0}** draws/frame{5}\n",
                    fps.Count, Median(sortedFps), fps.Average(), sortedFps[sortedFps.Count - 1], Median(sortedDraws),
                    peak > 0 ? String.Format(inv, " \u00B7 Peak VRAM {0:N0} MB", peak) : ""));
                // A pipeline or two compiling at first use is normal; a cold cache shows in many windows.
                text.Append("- Cache state: " + (compiling * 10 > fps.Count ?
                    "Cold (pipelines compiling during play \u2014 re-test on 2nd run)" : "Warm") + "\n");
            }
            if (!String.IsNullOrWhiteSpace(logName)) text.Append("- Log: " + Path.GetFileName(logName) + "\n");
            // No file paths, whatever the names above held.
            return Regex.Replace(text.ToString(), @"[A-Za-z]:\\[^\s)]*", "<path>");
        }

        private void RevealFolder(string path)
        {
            try
            {
                Directory.CreateDirectory(path);
                Process.Start("explorer.exe", Quote(path));
            }
            catch (Exception ex)
            {
                MessageBox.Show(window, ex.Message, window.Title, MessageBoxButton.OK, MessageBoxImage.Error);
            }
        }

        private static HardwareInfo TestHardware(double ram, double vram, uint vendor, int cores)
        {
            return new HardwareInfo { Cpu = "Test CPU 8-core", LogicalCores = cores, RamGb = ram, Gpu = "Test GPU", VramGb = vram, VendorId = vendor };
        }

        private void SelfTestTester()
        {
            // First run in an empty folder: the profile recommended for this PC.
            Profile first = RecommendedInitialProfile(hardware);
            if (settings.Current.Resolution != first.Resolution || settings.Current.Upscaler != first.Upscaler ||
                settings.Current.LodScale != first.LodScale)
                throw new InvalidOperationException("The first run did not take the recommended profile.");
            if (String.IsNullOrWhiteSpace(Find<TextBlock>("HardwareDetail").Text) || !Find<TextBlock>("HardwareDetail").Text.StartsWith("Detected: ") ||
                !Find<TextBlock>("ControllerDetail").Text.StartsWith("Controllers: XInput"))
                throw new InvalidOperationException("Setup does not show the detected hardware and controllers.");

            Profile nvidiaLow = RecommendedInitialProfile(TestHardware(16, 8, 0x10DE, 16));
            Profile amdLow = RecommendedInitialProfile(TestHardware(16, 8, 0x1002, 16));
            Profile nvidiaHigh = RecommendedInitialProfile(TestHardware(32, 16, 0x10DE, 24));
            if (nvidiaLow.Resolution != "720p" || nvidiaLow.Upscaler != "performance" || nvidiaLow.DlssPreset != "K" ||
                nvidiaLow.LodScale != "0.5" || nvidiaLow.TextureDetail != "1 level down" || nvidiaLow.RecordingWorkers != "6" ||
                nvidiaLow.Reverb != "dry" || nvidiaLow.StreamBudget != "2048" || nvidiaLow.RayTracing || nvidiaLow.FrameGeneration != "off" ||
                CurrentPreset(nvidiaLow) != "lowspec")
                throw new InvalidOperationException("16 GB RAM / 8 GB NVIDIA did not get Low spec with DLSS Performance.");
            if (amdLow.Upscaler != "fsr-performance" || amdLow.Resolution != "720p" || CurrentPreset(amdLow) != "lowspec")
                throw new InvalidOperationException("16 GB RAM / 8 GB AMD did not get Low spec with FSR Performance.");
            if (nvidiaHigh.Resolution != "1080p" || nvidiaHigh.Upscaler != "quality" || nvidiaHigh.LodScale != "default" ||
                nvidiaHigh.RayTracing || CurrentPreset(nvidiaHigh) != "recommended")
                throw new InvalidOperationException("32 GB RAM / 16 GB NVIDIA did not get Recommended.");
            if (RecommendedInitialProfile(TestHardware(32, 16, 0x1002, 24)).Upscaler != "fsr-quality")
                throw new InvalidOperationException("32 GB RAM / 16 GB AMD did not get FSR Quality.");

            settings.UseTestMenu = false;
            foreach (string mode in new[] { "performance", "balanced" })
            {
                string fsrArgs = StartInfo(new Profile { Resolution = "1080p", Upscaler = "fsr-" + mode }).Arguments;
                if (!fsrArgs.Contains("--dlss " + mode + " ") || !fsrArgs.Contains("LARP_UPSCALER=fsr") || fsrArgs.Contains("LARP_DLSS_PRESET"))
                    throw new InvalidOperationException("FSR " + mode + " did not launch with the FSR upscaler: " + fsrArgs);
            }
            if (!RenderEstimate(new Profile { Resolution = "1080p", Upscaler = "fsr-balanced" }).Contains("1114 × 626"))
                throw new InvalidOperationException("FSR Balanced render size is wrong.");

            // Cold cache in an empty folder, warm with a filled one.
            string pipelines = Path.Combine(stateDir, "cache", "pipelines");
            if (!IsShaderCacheCold(stateDir) || (SetupIssue() == null && Find<TextBlock>("StatusDetail").Text != ColdNotice))
                throw new InvalidOperationException("An empty cache is not reported cold on the Play screen.");
            Directory.CreateDirectory(Path.Combine(pipelines, "blobs"));
            for (int i = 0; i < 10; i++) File.WriteAllText(Path.Combine(pipelines, "blobs", i + ".bin"), "x");
            Refresh();
            if (IsShaderCacheCold(stateDir) || Find<TextBlock>("StatusDetail").Text == ColdNotice)
                throw new InvalidOperationException("A filled cache is still reported cold.");

            // The benchmark report.
            HardwareInfo hw = TestHardware(16, 8, 0x10DE, 16);
            hw.Cpu = "AMD Ryzen 7 6800H";
            hw.Gpu = "NVIDIA GeForce RTX 3070 Laptop GPU";
            const string frame = "2026-12-09T13:20:00Z  INFO larp_gpu::host: {0} fps, 33.0 ms/frame (9.0 ms preparing: copies 0.1 ms 0.2 MB; 0.0 ms on the GPU; 0.0 ms copying back 0.0 MB), {1} draws/frame; dropped per frame: 0 without a host pipeline ({2} being made), 0 indirect executions; RAM 9000 MB (8.79 GiB), commit 15000 MB (14.65 GiB)";
            const string memory = "2026-12-09T13:20:00Z  INFO larp_gpu::host: video memory as the system counts it, periodic: the card's own: budget 7250 MB, in use {0} MB, 10 MB could still be reserved, 0 MB reserved; the PC's shared with the card: budget 7155 MB, in use 6900 MB, 3705 MB could still be reserved";
            string log = String.Join("\n", new[] {
                "2026-12-09T13:19:00Z  INFO larp: version=DarlingLucia v2.0.2 (abc1234) console=series-s game=C:\\Users\\someone\\Games\\title",
                String.Format(CultureInfo.InvariantCulture, frame, "30.0", "6", "800"),
                String.Format(CultureInfo.InvariantCulture, memory, "4100"),
                String.Format(CultureInfo.InvariantCulture, frame, "22.0", "5000", "0"),
                String.Format(CultureInfo.InvariantCulture, frame, "18.0", "1600", "0"),
                String.Format(CultureInfo.InvariantCulture, memory, "5200"),
                String.Format(CultureInfo.InvariantCulture, frame, "30.0", "3000", "0"),
                String.Format(CultureInfo.InvariantCulture, frame, "20.0", "4000", "0"),
                String.Format(CultureInfo.InvariantCulture, frame, "40.0", "1400", "0") });
            Profile low = RecommendedInitialProfile(hw);
            string report = FormatBenchmarkReport(log, low, hw, @"C:\Users\someone\Logs\2026-12-09_18-49-53-088.log");
            string expected = "**DarlingLucia v2 Test Report**\n" +
                "- Hardware: AMD Ryzen 7 6800H (16T) \u00B7 NVIDIA GeForce RTX 3070 Laptop GPU (8.0 GB VRAM) \u00B7 16 GB RAM\n" +
                "- Build: DarlingLucia v2.0.2 (abc1234)\n" +
                "- Preset / Settings: Low spec (720p, DLSS Performance (Preset K), LOD 50%, Textures 1 level down, Workers 6, Reverb dry, Pool 2048 MiB, RT Off)\n" +
                "- Gameplay (4 windows): **22.0 FPS** median (22.5 mean / 30.0 max) \u00B7 **4,000** draws/frame \u00B7 Peak VRAM 5,200 MB\n" +
                "- Cache state: Warm\n" +
                "- Log: 2026-12-09_18-49-53-088.log\n";
            if (report != expected)
                throw new InvalidOperationException("The benchmark report is not as expected:\n" + report);
            if (!FormatBenchmarkReport("\uFEFFDarlingLucia v2.0.2 (9806897) | Log: C:\\Users\\someone\\play.log\n", low, hw, null)
                    .Contains("- Build: DarlingLucia v2.0.2 (9806897)\n") || Hardware.BoardGb(7.83) != 8 || Hardware.BoardGb(5.5) != 5.5)
                throw new InvalidOperationException("The runtime's first log line or the card's size did not read right.");
            string coldLog = log + "\n" + String.Format(CultureInfo.InvariantCulture, frame, "19.0", "4200", "3");
            if (!FormatBenchmarkReport(coldLog, low, hw, null).Contains("Cache state: Cold (pipelines compiling during play"))
                throw new InvalidOperationException("Pipelines compiling during play were not reported as a cold cache.");
            string empty = FormatBenchmarkReport("", low, hw, "x.log");
            if (!empty.Contains("No gameplay windows recorded (>1500 draws).") || !empty.Contains("- Hardware: AMD Ryzen 7 6800H") ||
                !empty.Contains("Low spec") || empty.Contains("FPS"))
                throw new InvalidOperationException("A log without gameplay did not give a hardware-and-settings report:\n" + empty);
            foreach (string text in new[] { report, empty, FormatBenchmarkReport(log, null, hw, null) })
                if (text.IndexOf(":\\", StringComparison.Ordinal) >= 0 || text.IndexOf("Users", StringComparison.OrdinalIgnoreCase) >= 0)
                    throw new InvalidOperationException("The benchmark report holds a file path:\n" + text);

            // The Sessions page button: off without a session log, on with one, and it reports that log.
            Refresh();
            if (Button("CopyReport").IsEnabled || LatestReport() != null)
                throw new InvalidOperationException("Copy benchmark report is enabled without a session log.");
            Directory.CreateDirectory(LogFolder);
            File.WriteAllText(Path.Combine(LogFolder, "play.log"), "not a session");
            File.WriteAllText(Path.Combine(LogFolder, "2026-12-09_18-49-53-088.log"), log);
            Refresh();
            HardwareInfo detected = hardware;
            hardware = hw;
            string fromButton = LatestReport();
            hardware = detected;
            if (!Button("CopyReport").IsEnabled || fromButton == null || !fromButton.Contains("**22.0 FPS** median"))
                throw new InvalidOperationException("Copy benchmark report did not use the latest session log.");
            File.Delete(Path.Combine(LogFolder, "2026-12-09_18-49-53-088.log"));
            File.Delete(Path.Combine(LogFolder, "play.log"));

            // An existing settings.json is never replaced by the first-run recommendation.
            string kept = Path.Combine(Path.GetTempPath(), "DarlingLucia Test " + Guid.NewGuid().ToString("N"));
            Directory.CreateDirectory(kept);
            Settings saved = new Settings();
            saved.Current = new Profile { Resolution = "1440p", Upscaler = "balanced", RayTracing = true };
            string savedFile = Path.Combine(kept, "settings.json");
            File.WriteAllText(savedFile, json.Serialize(saved));
            byte[] before = File.ReadAllBytes(savedFile);
            Launcher existing = new Launcher(LoadView(), kept);
            if (existing.settings.Current.Resolution != "1440p" || existing.settings.Current.Upscaler != "balanced" ||
                !existing.settings.Current.RayTracing || !File.ReadAllBytes(savedFile).SequenceEqual(before))
                throw new InvalidOperationException("An existing settings.json was replaced by the first-run profile.");
            Directory.Delete(kept, true);

            // The rest of the self-test expects an NVIDIA PC.
            hardware = TestHardware(16, 8, 0x10DE, 16);
        }

        private void SelfTest(string fixture)
        {
            SelfTestTester();
            GlyphTypeface face;
            if (!new Typeface(window.FontFamily, FontStyles.Normal, FontWeights.Normal, FontStretches.Normal).TryGetGlyphTypeface(out face) ||
                !face.FamilyNames.Values.Any(name => name == "Poppins"))
                throw new InvalidOperationException("The embedded Poppins typeface did not load.");
            Color testColor = Color.FromRgb(0x52, 0xD8, 0xC2);
            SetDotColor(testColor);
            Save();
            if (MotionTheme.GetDotColor(Find<ParticleField>("Dots")) != testColor || Load().DotColor != "#52D8C2")
                throw new InvalidOperationException("The dot color did not apply and persist.");
            SetDotColor(MotionTheme.DefaultColor);
            Profile profile = new Profile { Resolution = "720p", Upscaler = "dlaa" };
            settings.UseTestMenu = true;
            ProcessStartInfo info = StartInfo(profile);
            if (!info.Arguments.Contains("--res 720p --dlss dlaa") ||
                !info.Arguments.Contains("LARP_HW_RT=0") ||
                info.FileName != TestRuntime ||
                info.EnvironmentVariables["DARLINGLUCIA_MOD_MENU"] != "1" ||
                info.EnvironmentVariables["LARP_CONTROLS_INI"] != Path.Combine(stateDir, "data", "controls.ini") ||
                !info.EnvironmentVariables["LARP_DATA_DIR"].StartsWith(stateDir, StringComparison.OrdinalIgnoreCase) ||
                !RenderEstimate(profile).Contains("1280 × 720"))
                throw new InvalidOperationException("Test profile arguments or isolation do not match the launcher settings.");
            if (Quote(@"G:\test path\game.exe") != "\"G:\\test path\\game.exe\"")
                throw new InvalidOperationException("Executable paths with spaces must be quoted.");
            Profile tuning = new Profile { Resolution = "3440x1440", StreamBudget = "2048", LodScale = "0.5",
                TextureDetail = "1 level down", RecordingWorkers = "6", Reverb = "dry", FrameGeneration = "2x", FgType = "mvfg" };
            ProcessStartInfo tuned = StartInfo(tuning);
            if (!tuned.Arguments.Contains("--res 3440x1440") || !tuned.Arguments.Contains("--stream-budget 2048") ||
                !tuned.Arguments.Contains("LARP_LOD_SCALE=0.5") || !tuned.Arguments.Contains("\"LARP_TEXTURE_DETAIL=1 level down\"") ||
                !tuned.Arguments.Contains("LARP_SUBRENDER_WORKERS=6") || !tuned.Arguments.Contains("LARP_DSP_CONVOLVE=dry") ||
                !tuned.Arguments.Contains("--fg-type mvfg") || !RenderEstimate(tuning).Contains("3440 × 1440"))
                throw new InvalidOperationException("The tuning controls did not produce the expected runtime settings.");
            settings.Current = tuning;
            SyncProfile();
            UpdateProfile();
            Profile savedTuning = Load().Current;
            if (savedTuning.TextureDetail != "1 level down" || savedTuning.RecordingWorkers != "6" ||
                savedTuning.Reverb != "dry" || savedTuning.Resolution != "3440x1440")
                throw new InvalidOperationException("Tuning choices did not persist.");
            foreach (string page in new[] { "Graphics", "Setup", "Sessions", "Play" }) ShowPage(page);
            if (fixture != null)
            {
                settings.UseTestMenu = false;
                settings.Runtime = fixture;
                settings.Game = Path.GetDirectoryName(fixture);
                Start(profile);
                DispatcherFrame frame = new DispatcherFrame();
                Stopwatch wait = Stopwatch.StartNew();
                DispatcherTimer pump = new DispatcherTimer { Interval = TimeSpan.FromMilliseconds(30) };
                pump.Tick += delegate
                {
                    if (hasGameplay && !confirmed && process != null)
                    {
                        if (Button("ConfirmButton").Visibility != Visibility.Visible)
                            throw new InvalidOperationException("The active session cannot be marked as working.");
                        Confirm();
                    }
                    if (process == null || wait.Elapsed > TimeSpan.FromSeconds(12)) frame.Continue = false;
                };
                pump.Start();
                Dispatcher.PushFrame(frame);
                pump.Stop();
                if (process != null || settings.Latest == null || settings.Latest.FpsSamples != 1 ||
                    settings.Latest.Result != "Working launch confirmed" || settings.Working == null ||
                    !File.Exists(Path.Combine(LogFolder, settings.Latest.LogName)))
                    throw new InvalidOperationException("Simulated launch did not capture gameplay, the log, and the recovery profile.");
                Settings stored = json.Deserialize<Settings>(File.ReadAllText(SettingsFile));
                if (stored.Working.Upscaler != "dlaa" || stored.Latest.AverageFps != 24.5)
                    throw new InvalidOperationException("Session FPS and recovery profile did not persist.");
                if (Button("RetryButton").Visibility != Visibility.Visible || Button("ViewSession").Visibility != Visibility.Visible)
                    throw new InvalidOperationException("The completed session cannot be reviewed or retried.");
            }
            ShowPage("Graphics");
            Find<ComboBox>("Upscaler").ApplyTemplate();
            if (Find<ComboBox>("Upscaler").Template.FindName("PART_Popup", Find<ComboBox>("Upscaler")) == null)
                throw new InvalidOperationException("The styled upscaler selector is missing its dropdown.");
            if (Find<Border>("Drawer").Visibility != Visibility.Visible || Find<ScrollViewer>("PlayPage").Visibility != Visibility.Collapsed ||
                Button("PlayButton").Visibility != Visibility.Visible)
                throw new InvalidOperationException("The full settings page did not preserve the Play command.");
            RenderPreview("DarlingLucia-Test-graphics.png", 1200, 760);
            DismissDrawer();
            if (Find<Border>("Drawer").Visibility != Visibility.Collapsed || Find<ScrollViewer>("PlayPage").Visibility != Visibility.Visible)
                throw new InvalidOperationException("The settings view did not return to the launch screen.");
            Find<SpotlightBorder>("GameSpotlight").ShowSpotlight(new Point(675, 82));
            RenderPreview("DarlingLucia-Test-preview.png", 1200, 760);
            Find<ParticleField>("Dots").SetTime(4);
            RenderPreview("DarlingLucia-Test-motion.png", 1200, 760);
            string temp = Path.GetTempPath();
            if (File.ReadAllBytes(Path.Combine(temp, "DarlingLucia-Test-preview.png"))
                .SequenceEqual(File.ReadAllBytes(Path.Combine(temp, "DarlingLucia-Test-motion.png"))))
                throw new InvalidOperationException("The dot field did not change over time.");
            Find<SpotlightBorder>("GameSpotlight").ClearSpotlight();
            RenderPreview("DarlingLucia-Test-minimum.png", 940, 640);
            if (Find<Grid>("PlayLayout").ActualWidth > 759 || (fixture == null && Find<Grid>("PlayLayout").ActualHeight > 640))
                throw new InvalidOperationException("The Play screen does not fit the minimum window (" +
                    Find<Grid>("PlayLayout").ActualWidth + " × " + Find<Grid>("PlayLayout").ActualHeight + ").");
            RenderPreview("DarlingLucia-Test-maximized.png", 1920, 1008);
            if (Find<Grid>("PlayLayout").ActualHeight < 780 || Find<Grid>("PlayLayout").ActualWidth < 1200)
                throw new InvalidOperationException("The Play layout did not expand at desktop size.");
            SetValue("QuickProfile", "lowspec");
            string lowArgs = StartInfo(settings.Current).Arguments;
            if (Value("QuickProfile") != "lowspec" || Value("Reverb") != "dry" || Value("LodScale") != "0.5"
                || !lowArgs.Contains("LARP_DSP_CONVOLVE=dry") || !lowArgs.Contains("LARP_LOD_SCALE=0.5")
                || !lowArgs.Contains("\"LARP_TEXTURE_DETAIL=1 level down\"") || !lowArgs.Contains("LARP_SUBRENDER_WORKERS=6")
                || !lowArgs.Contains("--dlss performance ") || !lowArgs.Contains("--stream-budget 2048"))
                throw new InvalidOperationException("The low spec preset did not set its launch settings: " + lowArgs);
            SetValue("QuickProfile", "performance");
            if (settings.Current.Resolution != "720p" || settings.Current.Upscaler != "quality")
                throw new InvalidOperationException("The Play screen preset did not update the launch profile.");
            if (settings.Current.Reverb != "default" || settings.Current.LodScale != "default" || StartInfo(settings.Current).Arguments.Contains("LARP_DSP_CONVOLVE"))
                throw new InvalidOperationException("Leaving the low spec preset kept its settings.");
            ShowPage("Graphics");
            SetValue("Resolution", "1440p");
            if (settings.Current.Resolution != "1440p" || Value("QuickProfile") != "custom")
                throw new InvalidOperationException("The graphics view did not update the launch profile.");
            if (!System.Windows.Shell.WindowChrome.GetIsHitTestVisibleInChrome(Button("MaximizeWindow")) ||
                System.Windows.Shell.WindowChrome.GetWindowChrome(window) == null)
                throw new InvalidOperationException("The window controls are not attached to the window chrome.");
            File.WriteAllText(Path.Combine(Path.GetTempPath(), "DarlingLucia-Test-self-test.txt"),
                "Embedded Poppins, moving dots, saved dot color, view switching, quick presets (low spec included), tuning settings, mod menu routing, " +
                "first-run hardware profiles (settings.json kept), FSR modes, the cold-cache notice, and the benchmark report passed." +
                (fixture == null ? "" : " Simulated startup, FPS and log capture, and recovery profile persistence passed."));
        }

        private void RenderPreview(string filename, int width, int height)
        {
            FrameworkElement content = (FrameworkElement)window.Content;
            Thickness margin = content.Margin;
            Size size = new Size(width - margin.Left - margin.Right, height - margin.Top - margin.Bottom);
            content.Margin = new Thickness(0);
            content.Width = size.Width;
            content.Height = size.Height;
            content.InvalidateMeasure();
            content.Measure(size);
            content.Arrange(new Rect(size));
            content.UpdateLayout();
            window.Dispatcher.Invoke(DispatcherPriority.Render, new Action(delegate { }));
            content.Measure(size);
            content.Arrange(new Rect(size));
            content.UpdateLayout();
            DrawingVisual visual = new DrawingVisual();
            using (DrawingContext dc = visual.RenderOpen())
            {
                dc.DrawRectangle(window.Background, null, new Rect(0, 0, width, height));
                dc.DrawRectangle(new VisualBrush(content)
                    {
                        AutoLayoutContent = false,
                        ViewboxUnits = BrushMappingMode.Absolute,
                        Viewbox = new Rect(size)
                    }, null, new Rect(new Point(margin.Left, margin.Top), size));
            }
            RenderTargetBitmap bitmap = new RenderTargetBitmap(width, height, 96, 96, PixelFormats.Pbgra32);
            bitmap.Render(visual);
            PngBitmapEncoder png = new PngBitmapEncoder();
            png.Frames.Add(BitmapFrame.Create(bitmap));
            using (Stream preview = File.Create(Path.Combine(Path.GetTempPath(), filename)))
                png.Save(preview);
            content.ClearValue(FrameworkElement.WidthProperty);
            content.ClearValue(FrameworkElement.HeightProperty);
            content.Margin = margin;
        }
    }
}
