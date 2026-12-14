using System.ComponentModel;
using System.Windows;
using System.Windows.Controls;

namespace ExeApp;

public partial class MainWindow : Window
{
    private readonly ExeService _service;

    internal MainWindow(ExeService service)
    {
        InitializeComponent();
        _service = service;
        _service.StateChanged += () => Dispatcher.BeginInvoke(Render);
        Render();
    }

    public void SelectSection(int index)
    {
        if (index >= 0 && index < NavTabs.Items.Count)
        {
            NavTabs.SelectedIndex = index;
        }
    }

    private void OnClosing(object? sender, CancelEventArgs e)
    {
        // Closing the control panel minimizes into the system tray instead of stopping the device.
        e.Cancel = true;
        Hide();
    }

    private void Render()
    {
        TopStatusText.Text = _service.StatusLine;
        DeviceAddrBox.Text = _service.Device?.Address ?? "正在初始化密钥…";
        EndpointsText.Text = _service.Device is { Endpoints.Count: > 0 }
            ? string.Join("  ", _service.Device.Endpoints)
            : "-";
        BinaryText.Text = Paths.Binary ?? "未找到 exe.exe";
        DeviceStatusText.Text = _service.StatusLine + (_service.LastExit != null ? $"（上次 {_service.LastExit}）" : "");
        RestartDeviceBtn.Content = _service.IsRunning ? "重启设备" : "启动设备";
        StopDeviceBtn.IsEnabled = _service.IsRunning;
        StartupCheck.IsChecked = _service.IsStartupEnabled();
        DeviceMessageText.Text = _service.LastMessage ?? "";
        AuthMessageText.Text = _service.LastMessage ?? "";
        LogBox.Text = _service.RecentLogs;
        LogBox.ScrollToEnd();

        var callerMap = _service.Stats.ByCaller.ToDictionary(c => c.Caller);
        TrustList.ItemsSource = (_service.Device?.Trust ?? []).Select(addr => new TrustRow
        {
            Address = addr,
            StatsText = callerMap.TryGetValue(addr, out var s)
                ? $"累计 {s.Total} 次（成功 {s.Ok} · 失败 {s.Failed}）· 最近 {CallRecord.FormatTs(s.LastSeen)}"
                : "尚无调用记录",
        }).ToList();
        AuthEventsList.ItemsSource = _service.Stats.AuthEvents;

        var t = _service.Stats.Totals;
        StatTotal.Text = t.All.ToString();
        StatWeek.Text = $"近 7 天 {t.Last7d}";
        StatOk.Text = t.Ok.ToString();
        StatDay.Text = $"近 24 小时 {t.Last24h}";
        StatFailed.Text = (t.Failed + t.Cancelled).ToString();
        StatCancelled.Text = $"失败 {t.Failed} · 取消 {t.Cancelled}";
        StatRejected.Text = t.Rejected.ToString();
        StatAvgMs.Text = $"{t.AvgDurationMs} ms";
        StatCallers.Text = _service.Stats.ByCaller.Count.ToString();
        ByToolList.ItemsSource = _service.Stats.ByTool;
        ByCallerList.ItemsSource = _service.Stats.ByCaller;
        RecentCallsList.ItemsSource = _service.Stats.RecentCalls;

        PermissionsList.ItemsSource = _service.Permissions;
        BrowserCliText.Text = $"agent-browser : {_service.AgentBrowserPath ?? "未安装（npm install -g agent-browser）"}";
        DesktopCliText.Text = $"agent-desktop : {_service.AgentDesktopPath ?? "未安装（npm install -g agent-desktop）"}";

        CallerAddrBox.Text = _service.Caller?.Address ?? "尚未初始化调用方钥匙";
        InitCallerBtn.Visibility = _service.Caller == null ? Visibility.Visible : Visibility.Collapsed;
        McpDevicesList.ItemsSource = (_service.Caller?.Devices ?? new Dictionary<string, string>())
            .OrderBy(kv => kv.Key)
            .Select(kv => new McpDeviceRow { Label = kv.Key, Address = kv.Value })
            .ToList();
        var prefix = _service.Caller?.ToolPrefix ?? "exe";
        var bin = (Paths.Binary ?? "exe.exe").Replace("\\", "\\\\");
        McpSnippetBox.Text =
            "{\n" +
            "  \"mcpServers\": {\n" +
            $"    \"{prefix}\": {{\n" +
            "      \"type\": \"stdio\",\n" +
            $"      \"command\": \"{bin}\",\n" +
            "      \"args\": [\"mcp\"]\n" +
            "    }\n" +
            "  }\n" +
            "}";
    }

    private void OnRefreshAll(object sender, RoutedEventArgs e)
    {
        _service.ReloadConfig();
        _service.RefreshStats();
        _service.RefreshPermissions();
    }

    private void OnCopyDeviceAddress(object sender, RoutedEventArgs e)
    {
        if (_service.Device?.Address is { } addr) System.Windows.Clipboard.SetText(addr);
    }

    private void OnRestartDevice(object sender, RoutedEventArgs e) => _service.RestartDevice();
    private void OnStopDevice(object sender, RoutedEventArgs e) => _service.StopDevice();
    private void OnHandover(object sender, RoutedEventArgs e) => _service.HandoverFromTask();
    private void OnToggleStartup(object sender, RoutedEventArgs e) => _service.SetStartupEnabled(StartupCheck.IsChecked == true);
    private void OnRefreshPermissions(object sender, RoutedEventArgs e) => _service.RefreshPermissions();

    private void OnAllowCaller(object sender, RoutedEventArgs e)
    {
        var addr = NewCallerBox.Text.Trim();
        if (!Base58.IsAddress(addr))
        {
            AuthMessageText.Text = "不是有效的 eXe 地址";
            return;
        }
        _service.AllowCaller(addr);
        NewCallerBox.Clear();
    }

    private void OnRevokeCaller(object sender, RoutedEventArgs e)
    {
        if (sender is System.Windows.Controls.Button { Tag: string addr })
        {
            _service.RevokeCaller(addr);
        }
    }

    private void OnPermissionAction(object sender, RoutedEventArgs e)
    {
        if (sender is System.Windows.Controls.Button { Tag: string id })
        {
            _service.TriggerPermissionAction(id);
        }
    }

    private void OnInitCaller(object sender, RoutedEventArgs e) => _service.InitCaller();

    private void OnCopyCallerAddress(object sender, RoutedEventArgs e)
    {
        if (_service.Caller?.Address is { } addr) System.Windows.Clipboard.SetText(addr);
    }

    private void OnAddMcpDevice(object sender, RoutedEventArgs e)
    {
        if (_service.Caller == null) return;
        var label = McpLabelBox.Text.Trim();
        var addr = McpAddrBox.Text.Trim();
        if (string.IsNullOrEmpty(label) || !Base58.IsAddress(addr)) return;
        var next = new Dictionary<string, string>(_service.Caller.Devices) { [label] = addr };
        _service.SetCallerDevices(next);
        McpLabelBox.Clear();
        McpAddrBox.Clear();
    }

    private void OnRemoveMcpDevice(object sender, RoutedEventArgs e)
    {
        if (_service.Caller == null) return;
        if (sender is System.Windows.Controls.Button { Tag: string label })
        {
            var next = new Dictionary<string, string>(_service.Caller.Devices);
            next.Remove(label);
            _service.SetCallerDevices(next);
        }
    }

    private void OnCopySnippet(object sender, RoutedEventArgs e) => System.Windows.Clipboard.SetText(McpSnippetBox.Text);
}
