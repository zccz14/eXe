using System.Drawing;
using System.Windows;
using System.Windows.Threading;
using Forms = System.Windows.Forms;

namespace ExeApp;

public partial class App : System.Windows.Application
{
    private readonly ExeService _service = new();
    private Forms.NotifyIcon? _tray;
    private MainWindow? _mainWindow;
    private TrayPopupWindow? _popup;
    private DispatcherTimer? _pollTimer;

    protected override void OnStartup(StartupEventArgs e)
    {
        base.OnStartup(e);
        _service.Bootstrap();
        _mainWindow = new MainWindow(_service);
        _popup = new TrayPopupWindow(_service, OpenControlPanel, QuitApp);

        SetupTrayIcon();
        _service.StateChanged += () => Dispatcher.BeginInvoke(UpdateTrayIcon);

        _pollTimer = new DispatcherTimer { Interval = TimeSpan.FromSeconds(10) };
        _pollTimer.Tick += (_, _) => _service.RefreshStats();
        _pollTimer.Start();

        var startHidden = e.Args.Any(arg => arg.Equals("--tray", StringComparison.OrdinalIgnoreCase));
        if (!startHidden)
        {
            OpenControlPanel(0);
        }
    }

    private void SetupTrayIcon()
    {
        var menu = new Forms.ContextMenuStrip();
        menu.Items.Add("打开控制面板", null, (_, _) => OpenControlPanel(0));
        menu.Items.Add("权限检查与授权", null, (_, _) => OpenControlPanel(3));
        menu.Items.Add(new Forms.ToolStripSeparator());
        menu.Items.Add("重启设备", null, (_, _) => _service.RestartDevice());
        menu.Items.Add("停止设备", null, (_, _) => _service.StopDevice());
        menu.Items.Add(new Forms.ToolStripSeparator());
        menu.Items.Add("退出 eXe", null, (_, _) => QuitApp());

        _tray = new Forms.NotifyIcon
        {
            Text = "eXe — 设备托管中",
            Icon = CreateStatusIcon(running: true, warning: false),
            Visible = true,
            ContextMenuStrip = menu,
        };
        _tray.MouseClick += (_, args) =>
        {
            if (args.Button == Forms.MouseButtons.Left)
            {
                Dispatcher.BeginInvoke(TogglePopup);
            }
        };
        UpdateTrayIcon();
    }

    private void UpdateTrayIcon()
    {
        if (_tray == null) return;
        var warning = _service.MissingPermissionsCount > 0 || _service.NeedsHandover;
        _tray.Text = $"eXe — {_service.StatusLine}";
        var oldIcon = _tray.Icon;
        _tray.Icon = CreateStatusIcon(_service.IsRunning, warning);
        oldIcon?.Dispose();
    }

    private static Icon CreateStatusIcon(bool running, bool warning)
    {
        using var bmp = new Bitmap(32, 32);
        using var g = Graphics.FromImage(bmp);
        g.SmoothingMode = System.Drawing.Drawing2D.SmoothingMode.AntiAlias;
        g.Clear(Color.Transparent);
        var bg = running ? Color.FromArgb(24, 24, 27) : Color.FromArgb(113, 113, 122);
        using var bgBrush = new SolidBrush(bg);
        g.FillEllipse(bgBrush, 2, 2, 28, 28);
        using var font = new Font("Segoe UI", 11, System.Drawing.FontStyle.Bold);
        using var textBrush = new SolidBrush(Color.White);
        g.DrawString("eX", font, textBrush, 4, 6);
        var dotColor = warning ? Color.FromArgb(245, 158, 11) : running ? Color.FromArgb(34, 197, 94) : Color.FromArgb(161, 161, 170);
        using var dotBrush = new SolidBrush(dotColor);
        g.FillEllipse(dotBrush, 21, 21, 9, 9);
        return Icon.FromHandle(bmp.GetHicon());
    }

    private void TogglePopup()
    {
        if (_popup == null) return;
        if (_popup.IsVisible)
        {
            _popup.Hide();
            return;
        }
        _service.ReloadConfig();
        _service.RefreshStats();
        _service.RefreshPermissions();
        _popup.ShowNearTray();
    }

    private void OpenControlPanel(int sectionIndex)
    {
        _popup?.Hide();
        if (_mainWindow == null) return;
        _mainWindow.SelectSection(sectionIndex);
        if (!_mainWindow.IsVisible) _mainWindow.Show();
        if (_mainWindow.WindowState == WindowState.Minimized) _mainWindow.WindowState = WindowState.Normal;
        _mainWindow.Activate();
    }

    private void QuitApp()
    {
        _pollTimer?.Stop();
        _service.StopDevice();
        if (_tray != null)
        {
            _tray.Visible = false;
            _tray.Dispose();
            _tray = null;
        }
        Shutdown();
    }
}
