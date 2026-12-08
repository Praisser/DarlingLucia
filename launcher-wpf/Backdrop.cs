using System;
using System.Diagnostics;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Input;
using System.Windows.Media;
using System.Windows.Threading;

namespace DarlingLuciaTest
{
    public static class MotionTheme
    {
        public static readonly Color DefaultColor = Color.FromRgb(164, 150, 255);

        public static readonly DependencyProperty DotColorProperty = DependencyProperty.RegisterAttached(
            "DotColor", typeof(Color), typeof(MotionTheme),
            new FrameworkPropertyMetadata(DefaultColor, FrameworkPropertyMetadataOptions.Inherits, ColorChanged));

        public static void SetDotColor(DependencyObject target, Color value) { target.SetValue(DotColorProperty, value); }
        public static Color GetDotColor(DependencyObject target) { return (Color)target.GetValue(DotColorProperty); }

        private static void ColorChanged(DependencyObject target, DependencyPropertyChangedEventArgs change)
        {
            ParticleField field = target as ParticleField;
            if (field != null) field.UpdateColors((Color)change.NewValue);
            SpotlightBorder border = target as SpotlightBorder;
            if (border != null) border.UpdateColor((Color)change.NewValue);
        }
    }

    public sealed class ParticleField : FrameworkElement
    {
        private struct Dot
        {
            public double X, Y, Drift, Rise, Phase, Radius;
            public int Shade;
        }

        private readonly Dot[] dots = new Dot[230];
        private readonly SolidColorBrush[] colors = new SolidColorBrush[5];
        private readonly DispatcherTimer timer;
        private readonly Stopwatch clock = new Stopwatch();
        private Window host;
        private double seconds;

        public ParticleField()
        {
            Random random = new Random(2727);
            for (int i = 0; i < dots.Length; i++)
            {
                dots[i] = new Dot
                {
                    X = random.NextDouble(), Y = random.NextDouble(), Drift = 2 + random.NextDouble() * 8,
                    Rise = 5 + random.NextDouble() * 10, Phase = random.NextDouble() * Math.PI * 2,
                    Radius = 0.65 + random.NextDouble() * 1.3, Shade = random.Next(colors.Length)
                };
            }
            UpdateColors(MotionTheme.DefaultColor);
            timer = new DispatcherTimer(DispatcherPriority.Render, Dispatcher) { Interval = TimeSpan.FromMilliseconds(30) };
            timer.Tick += delegate { SetTime(clock.Elapsed.TotalSeconds); };
            Loaded += delegate
            {
                host = Window.GetWindow(this);
                if (host == null) return;
                host.Activated += UpdateMotion;
                host.Deactivated += UpdateMotion;
                host.StateChanged += UpdateMotion;
                UpdateMotion(this, EventArgs.Empty);
            };
            Unloaded += delegate
            {
                timer.Stop();
                clock.Stop();
                if (host == null) return;
                host.Activated -= UpdateMotion;
                host.Deactivated -= UpdateMotion;
                host.StateChanged -= UpdateMotion;
                host = null;
            };
        }

        internal void UpdateColors(Color color)
        {
            for (int i = 0; i < colors.Length; i++)
            {
                SolidColorBrush brush = new SolidColorBrush(Color.FromArgb((byte)(61 + i * 24), color.R, color.G, color.B));
                brush.Freeze();
                colors[i] = brush;
            }
            InvalidateVisual();
        }

        internal void SetTime(double time)
        {
            seconds = time;
            InvalidateVisual();
        }

        private void UpdateMotion(object sender, EventArgs args)
        {
            if (host != null && host.IsActive && host.WindowState != WindowState.Minimized && SystemParameters.ClientAreaAnimation)
            {
                clock.Start();
                timer.Start();
            }
            else
            {
                timer.Stop();
                clock.Stop();
            }
        }

        protected override void OnRender(DrawingContext drawing)
        {
            double width = ActualWidth;
            double height = ActualHeight;
            if (width <= 0 || height <= 0) return;
            int count = Math.Min(dots.Length, Math.Max(25, (int)(width * height / 3650)));
            for (int i = 0; i < count; i++)
            {
                Dot dot = dots[i];
                double x = Wrap(dot.X * width + dot.Drift * seconds + 6 * Math.Sin(dot.Phase + seconds * 0.42), width);
                double y = Wrap(dot.Y * height - dot.Rise * seconds, height);
                drawing.DrawEllipse(colors[dot.Shade], null, new Point(x, y), dot.Radius, dot.Radius);
            }
        }

        private static double Wrap(double position, double length)
        {
            position %= length;
            return position < 0 ? position + length : position;
        }
    }

    public sealed class SpotlightBorder : Border
    {
        private readonly RadialGradientBrush glow = new RadialGradientBrush
        {
            MappingMode = BrushMappingMode.Absolute,
            RadiusX = 136,
            RadiusY = 83,
            Opacity = 0
        };

        public SpotlightBorder()
        {
            UpdateColor(MotionTheme.DefaultColor);
        }

        internal void UpdateColor(Color color)
        {
            glow.GradientStops.Clear();
            glow.GradientStops.Add(new GradientStop(Color.FromArgb(54, color.R, color.G, color.B), 0));
            glow.GradientStops.Add(new GradientStop(Color.FromArgb(16, color.R, color.G, color.B), 0.54));
            glow.GradientStops.Add(new GradientStop(Color.FromArgb(0, color.R, color.G, color.B), 1));
        }

        internal void ShowSpotlight(Point position)
        {
            glow.GradientOrigin = position;
            glow.Center = position;
            glow.Opacity = 1;
        }

        internal void ClearSpotlight() { glow.Opacity = 0; }

        protected override void OnMouseMove(MouseEventArgs e)
        {
            base.OnMouseMove(e);
            ShowSpotlight(e.GetPosition(this));
        }

        protected override void OnMouseLeave(MouseEventArgs e)
        {
            base.OnMouseLeave(e);
            ClearSpotlight();
        }

        protected override void OnRender(DrawingContext drawing)
        {
            base.OnRender(drawing);
            double radius = CornerRadius.TopLeft;
            drawing.DrawRoundedRectangle(glow, null, new Rect(RenderSize), radius, radius);
        }
    }
}
