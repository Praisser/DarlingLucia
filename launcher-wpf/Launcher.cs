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
    }

    public sealed class Settings
    {
        public string Runtime = Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "bin", "DarlingLucia.exe");
        public string Game = "";
        public bool UseTestMenu = false;
        public bool AllowNativeMods = true;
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
        private readonly Window window;
        private readonly string stateDir;
        private readonly JavaScriptSerializer json = new JavaScriptSerializer();
        private readonly List<string> recentLines = new List<string>();
        private readonly DispatcherTimer timer;
        private readonly Settings settings;
        private Process process;
        private StreamWriter log;
        private Profile launchedProfile;
        private bool hasGameplay;
        private bool confirmed;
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
                Window view;
                using (Stream resource = Assembly.GetExecutingAssembly().GetManifestResourceStream("Launcher.xaml"))
                using (StreamReader markup = new StreamReader(resource))
                {
                    string assembly = Assembly.GetExecutingAssembly().GetName().Name;
                    string xaml = markup.ReadToEnd().Replace("xmlns:fx=\"clr-namespace:DarlingLuciaTest\"",
                        "xmlns:fx=\"clr-namespace:DarlingLuciaTest;assembly=" + assembly + "\"");
                    view = (Window)XamlReader.Parse(xaml);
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

        private Launcher(Window view, string storage)
        {
            window = view;
            stateDir = storage;
            settings = Load();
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
                "AMD FSR 3 Quality", "fsr-quality", "Xbox upscaler (experimental)", "off");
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
            Button("OpenDataFolder").Click += delegate { RevealFolder(Path.Combine(stateDir, "Data")); };
            Button("OpenCacheFolder").Click += delegate { RevealFolder(Path.Combine(stateDir, "Cache")); };
            Button("OpenModsFolder").Click += delegate { RevealFolder(Path.Combine(Path.GetDirectoryName(ActiveRuntime) ?? stateDir, "mods")); };
            Button("WarmupShaders").Click += delegate { Start(settings.Current, true); };
            Button("SetupD3d12").Click += delegate { RunTool("Setup D3D12", "get-d3d12"); };
            Button("SetupDlss").Click += delegate { RunTool("Setup DLSS", "get-dlss"); };
            Button("SetupFsr").Click += delegate { RunTool("Setup FSR", "get-fsr"); };
            Button("ApplyNvProfile").Click += delegate { RunTool("Apply NVIDIA profile", "nv-profile", "--mb", "1024"); };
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

        private void ApplyPreset(string preset)
        {
            Profile p = settings.Current;
            p.Resolution = preset == "recommended" ? "1080p" : "720p";
            p.Upscaler = preset == "dlaa" ? "dlaa" : preset == "lowspec" ? "performance" : "quality";
            p.RayTracing = false;
            p.FrameGeneration = "off";
            bool low = preset == "lowspec";
            p.DlssPreset = "K";
            p.LodScale = low ? "0.5" : "default";
            p.TextureDetail = low ? "1 level down" : "default";
            p.RecordingWorkers = low ? "6" : "default";
            p.Reverb = low ? "dry" : "default";
            if (low) p.StreamBudget = "2048";
            SyncProfile();
            SaveFromUi();
            Refresh();
        }

        private static string CurrentPreset(Profile profile)
        {
            if (profile.RayTracing || profile.FrameGeneration != "off") return "custom";
            if (profile.Upscaler == "performance" && profile.Resolution == "720p" && profile.LodScale == "0.5"
                && profile.TextureDetail == "1 level down" && profile.RecordingWorkers == "6" && profile.Reverb == "dry"
                && profile.StreamBudget == "2048" && profile.DlssPreset == "K") return "lowspec";
            bool defaultTuning = (String.IsNullOrWhiteSpace(profile.LodScale) || profile.LodScale == "default")
                && (String.IsNullOrWhiteSpace(profile.TextureDetail) || profile.TextureDetail == "default")
                && (String.IsNullOrWhiteSpace(profile.RecordingWorkers) || profile.RecordingWorkers == "default")
                && (String.IsNullOrWhiteSpace(profile.Reverb) || profile.Reverb == "default");
            if (!defaultTuning) return "custom";
            if (profile.Upscaler == "quality" && profile.Resolution == "1080p") return "recommended";
            if (profile.Upscaler == "quality" && profile.Resolution == "720p") return "performance";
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
                case "balanced": return .58;
                case "performance": return .5;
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
            Text("Footer", settings.UseTestMenu ? "Aile test runtime" : "DarlingLucia v2 runtime");
            Text("StatusText", problem != null ? "Setup required" : status ?? "Ready to play");
            string explanation = problem ?? detail;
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
            string upscalerArg = p.Upscaler == "fsr-quality" ? "quality" : p.Upscaler;
            args.AddRange(new[] { "--res", p.Resolution, "--dlss", upscalerArg, "--framegen", p.FrameGeneration });
            if (p.FrameGeneration != "off" && !String.IsNullOrWhiteSpace(p.FgType) && p.FgType != "auto")
                args.AddRange(new[] { "--fg-type", p.FgType });
            if (p.Upscaler == "fsr-quality") args.AddRange(new[] { "--set", "LARP_UPSCALER=fsr" });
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
                launchedProfile = profile.Copy();
                settings.Latest = new Session
                {
                    Date = DateTime.Now.ToString("g", CultureInfo.CurrentCulture),
                    LogName = logName, Profile = Summary(profile), Result = "In progress"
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
            settings.Latest.Result = code != 0 ? "Exited with code " + code :
                confirmed ? "Working launch confirmed" : "Exited without a confirmed picture";
            status = settings.Latest.Result;
            detail = code == 0 ? "See the session log for startup details." : "View the log or retry your last working profile.";
            SaveFromUi();
            Refresh();
            UpdateSessionView();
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

        private void SelfTest(string fixture)
        {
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
                "Embedded Poppins, moving dots, saved dot color, view switching, quick presets (low spec included), tuning settings, and mod menu routing passed." +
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
