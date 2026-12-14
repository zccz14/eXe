using System.Windows;

namespace ExeApp;

public partial class TrayPopupWindow : Window
{
    private readonly ExeService _service;
    private readonly Action<int> _openPanel;
    private readonly Action _quit;

    internal TrayPopupWindow(ExeService service, Action<int> openPanel, Action quit)
    {
        InitializeComponent();
        _service = service;
        _openPanel = openPanel;
        _quit = quit;
        _service.StateChanged += () => Dispatcher.BeginInvoke(Render);
        Render();
    }

    public void ShowNearTray()
    {
        Render();
        var area = SystemParameters.WorkArea;
        Show();
        UpdateLayout();
        Left = area.Right - ActualWidth - 12;
        Top = area.Bottom - ActualHeight - 12;
        Activate();
    }

    private void Render()
    {
        StatusText.Text = _service.StatusLine;
        RestartBtn.Content = _service.IsRunning ? "重启" : "启动";
        StopBtn.IsEnabled = _service.IsRunning;
        AddressText.Text = _service.Device?.Address is { } addr ? Base58.Short(addr) : "正在初始化…";
        TotalText.Text = _service.Stats.Totals.All.ToString();
        DayText.Text = _service.Stats.Totals.Last24h.ToString();
        TrustText.Text = (_service.Device?.Trust.Count ?? 0).ToString();
        RejectedText.Text = _service.Stats.Totals.Rejected.ToString();
        var missing = _service.MissingPermissionsCount;
        PermText.Text = missing > 0 ? $"有 {missing} 项系统权限未配置" : "系统权限检查正常";
    }

    private void OnDeactivated(object? sender, EventArgs e) => Hide();
    private void OnRestart(object sender, RoutedEventArgs e) => _service.RestartDevice();
    private void OnStop(object sender, RoutedEventArgs e) => _service.StopDevice();
    private void OnOpenPanel(object sender, RoutedEventArgs e) => _openPanel(0);
    private void OnOpenPermissions(object sender, RoutedEventArgs e) => _openPanel(3);
    private void OnQuit(object sender, RoutedEventArgs e) => _quit();

    private void OnCopyAddress(object sender, RoutedEventArgs e)
    {
        var addr = _service.Device?.Address;
        if (addr == null) return;
        System.Windows.Clipboard.SetText(addr);
        CopyBtn.Content = "已复制";
        Task.Delay(1500).ContinueWith(_ => Dispatcher.BeginInvoke(() => CopyBtn.Content = "复制"));
    }
}
