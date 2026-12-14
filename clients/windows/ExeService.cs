using System.Diagnostics;
using System.Drawing;
using System.IO;
using System.Security.Principal;
using System.Text;
using System.Text.Json;
using System.Text.RegularExpressions;
using Microsoft.Win32;

namespace ExeApp;

internal sealed class ExeService
{
    private const string RunKeyPath = @"Software\Microsoft\Windows\CurrentVersion\Run";
    private const string RunValueName = "eXe";

    private readonly object _logSync = new();
    private readonly List<string> _lines = [];
    private Process? _child;
    private bool _stopping;
    private int _restarts;

    public bool IsRunning { get; private set; }
    public bool NeedsHandover { get; private set; }
    public string? LastExit { get; private set; }
    public string? LastMessage { get; private set; }
    public DeviceConfig? Device { get; private set; }
    public CallerConfig? Caller { get; private set; }
    public StatsReport Stats { get; private set; } = new();
    public List<PermissionCheckItem> Permissions { get; private set; } = [];
    public string? AgentBrowserPath { get; private set; }
    public string? AgentDesktopPath { get; private set; }

    public event Action? StateChanged;

    public string StatusLine => NeedsHandover
        ? "地址被计划任务占用"
        : IsRunning ? "设备运行中" : "设备未运行";

    public int MissingPermissionsCount => Permissions.Count(p => !p.Granted);

    public string RecentLogs
    {
        get
        {
            lock (_logSync)
            {
                return _lines.Count == 0 ? "（尚无输出）" : string.Join(Environment.NewLine, _lines.TakeLast(200));
            }
        }
    }

    public void Bootstrap()
    {
        ReloadConfig();
        if (Device == null)
        {
            RunCli(["init"], "已为本机生成 eXe 密钥");
        }
        RefreshStats();
        RefreshPermissions();
        StartDevice();
    }

    public void ReloadConfig()
    {
        var devText = Paths.ReadText(Paths.DeviceConfig);
        Device = devText != null ? ParseDevice(devText) : null;
        var callerText = Paths.ReadText(Paths.CallerConfig);
        Caller = callerText != null ? ParseCaller(callerText) : null;
        StateChanged?.Invoke();
    }

    public void RefreshStats()
    {
        var bin = Paths.Binary;
        if (bin == null) return;
        Task.Run(() =>
        {
            try
            {
                var psi = new ProcessStartInfo(bin, "stats --json")
                {
                    CreateNoWindow = true,
                    UseShellExecute = false,
                    RedirectStandardOutput = true,
                    RedirectStandardError = true,
                    StandardOutputEncoding = Encoding.UTF8,
                };
                using var proc = Process.Start(psi);
                if (proc == null) return;
                var json = proc.StandardOutput.ReadToEnd();
                proc.WaitForExit(5000);
                if (proc.ExitCode != 0) return;
                var parsed = JsonSerializer.Deserialize<StatsReport>(json);
                if (parsed != null)
                {
                    Stats = parsed;
                    StateChanged?.Invoke();
                }
            }
            catch
            {
                // Keep last report on transient read failure.
            }
        });
    }

    public void StartDevice()
    {
        if (_child != null) return;
        var bin = Paths.Binary;
        if (bin == null)
        {
            AppendLog("找不到 exe.exe：请使用完整 Windows 桌面客户端包或安装 exe CLI");
            StateChanged?.Invoke();
            return;
        }
        _stopping = false;
        var psi = new ProcessStartInfo(bin, "run")
        {
            CreateNoWindow = true,
            UseShellExecute = false,
            RedirectStandardOutput = true,
            RedirectStandardError = true,
            StandardOutputEncoding = Encoding.UTF8,
            StandardErrorEncoding = Encoding.UTF8,
        };
        psi.Environment["RUST_LOG"] = Environment.GetEnvironmentVariable("RUST_LOG") ?? "info";
        psi.Environment["EXE_HOSTED_BY_APP"] = "1";

        var proc = new Process { StartInfo = psi, EnableRaisingEvents = true };
        proc.OutputDataReceived += (_, e) => { if (e.Data != null) AppendLog(e.Data); };
        proc.ErrorDataReceived += (_, e) => { if (e.Data != null) AppendLog(e.Data); };
        proc.Exited += (_, _) => OnExited(proc);

        try
        {
            proc.Start();
            proc.BeginOutputReadLine();
            proc.BeginErrorReadLine();
            _child = proc;
            IsRunning = true;
            AppendLog($"started {bin} run");
        }
        catch (Exception ex)
        {
            AppendLog($"启动失败：{ex.Message}");
        }
        StateChanged?.Invoke();
    }

    public void StopDevice()
    {
        _stopping = true;
        try
        {
            if (_child is { HasExited: false })
            {
                _child.Kill(entireProcessTree: true);
            }
        }
        catch
        {
            // Ignore race on exit.
        }
    }

    public void RestartDevice()
    {
        if (!IsRunning)
        {
            StartDevice();
            return;
        }
        StopDevice();
        Task.Delay(600).ContinueWith(_ => StartDevice());
    }

    public void HandoverFromTask()
    {
        RunCli(["uninstall"], "已移除 Windows 计划任务（钥匙与 trust 保留）；由桌面端接手");
        NeedsHandover = false;
        _restarts = 0;
        Task.Delay(800).ContinueWith(_ => RestartDevice());
    }

    public void AllowCaller(string address) =>
        RunCli(["trust", "--source", "app", address], $"已允许 {Base58.Short(address)}");

    public void RevokeCaller(string address) =>
        RunCli(["untrust", "--source", "app", address], $"已撤销 {Base58.Short(address)}");

    public void InitCaller() =>
        RunCli(["mcp", "init"], "已初始化本机调用方钥匙");

    public void SetCallerDevices(Dictionary<string, string> devices)
    {
        var text = Paths.ReadText(Paths.CallerConfig);
        if (text == null) return;
        var body = string.Join("\n", devices.OrderBy(kv => kv.Key).Select(kv => $"{kv.Key} = \"{kv.Value}\""));
        var regex = new Regex(@"(?m)^\[devices\][^\[]*");
        text = regex.IsMatch(text)
            ? regex.Replace(text, $"[devices]\n{body}\n")
            : $"{text}\n[devices]\n{body}\n";
        File.WriteAllText(Paths.CallerConfig, text, Encoding.UTF8);
        LastMessage = "设备表已保存";
        ReloadConfig();
    }

    public bool IsStartupEnabled()
    {
        using var key = Registry.CurrentUser.OpenSubKey(RunKeyPath, writable: false);
        return key?.GetValue(RunValueName) is string value && !string.IsNullOrWhiteSpace(value);
    }

    public void SetStartupEnabled(bool enabled)
    {
        using var key = Registry.CurrentUser.OpenSubKey(RunKeyPath, writable: true)
            ?? Registry.CurrentUser.CreateSubKey(RunKeyPath);
        if (enabled)
        {
            var exePath = Environment.ProcessPath ?? Path.Combine(AppContext.BaseDirectory, "eXe.exe");
            key.SetValue(RunValueName, $"\"{exePath}\" --tray");
            LastMessage = "已开启登录时自动启动";
        }
        else
        {
            key.DeleteValue(RunValueName, throwOnMissingValue: false);
            LastMessage = "已关闭登录时自动启动";
        }
        RefreshPermissions();
        StateChanged?.Invoke();
    }

    public void RefreshPermissions()
    {
        var interactive = Environment.UserInteractive && Process.GetCurrentProcess().SessionId != 0;
        var isAdmin = new WindowsPrincipal(WindowsIdentity.GetCurrent()).IsInRole(WindowsBuiltInRole.Administrator);
        var screenOk = ProbeScreenCapture();
        var startupOk = IsStartupEnabled();

        Permissions =
        [
            new PermissionCheckItem
            {
                Id = "session",
                Title = "交互式桌面会话",
                Detail = "桌面自动化与窗口操作要求运行在用户登录会话（非 Session 0）",
                Granted = interactive,
                StatusText = interactive ? "正常（当前用户桌面会话）" : "非交互式会话",
                ActionLabel = "打开设置",
            },
            new PermissionCheckItem
            {
                Id = "screen",
                Title = "屏幕采集能力",
                Detail = "实测当前桌面像素读取能力（供截图与桌面自动化使用）",
                Granted = screenOk,
                StatusText = screenOk ? "实测通过" : "未能读取屏幕，请检查系统隐私或远程桌面状态",
                ActionLabel = "打开隐私设置",
            },
            new PermissionCheckItem
            {
                Id = "uac",
                Title = "管理员权限（UAC）",
                Detail = "操作管理员窗口、系统目录或安装驱动时需要提权；普通命令可不开启",
                Granted = isAdmin,
                StatusText = isAdmin ? "已以管理员身份运行" : "标准用户权限（按需可一键唤起 UAC 提权）",
                ActionLabel = "唤起 UAC 提权",
            },
            new PermissionCheckItem
            {
                Id = "startup",
                Title = "登录时自动启动",
                Detail = "确保重启电脑后桌面客户端回到系统托盘，设备持续在线",
                Granted = startupOk,
                StatusText = startupOk ? "已登记到当前用户启动项" : "未开启自启",
                ActionLabel = "开启自启",
            },
            new PermissionCheckItem
            {
                Id = "firewall",
                Title = "出站网络与防火墙",
                Detail = "设备仅主动发起出站 HTTPS/SSE 连接中继，无需开放入站端口",
                Granted = true,
                StatusText = "仅需出站 HTTPS（443）",
                ActionLabel = "防火墙设置",
            },
        ];

        AgentBrowserPath = Paths.FindCompanion("agent-browser");
        AgentDesktopPath = Paths.FindCompanion("agent-desktop");
        StateChanged?.Invoke();
    }

    public void TriggerPermissionAction(string id)
    {
        switch (id)
        {
            case "uac":
                try
                {
                    var exePath = Environment.ProcessPath ?? Path.Combine(AppContext.BaseDirectory, "eXe.exe");
                    StopDevice();
                    Process.Start(new ProcessStartInfo(exePath) { UseShellExecute = true, Verb = "runas" });
                    System.Windows.Application.Current.Dispatcher.Invoke(() => System.Windows.Application.Current.Shutdown());
                }
                catch (Exception ex)
                {
                    LastMessage = $"未完成 UAC 提权：{ex.Message}";
                    StateChanged?.Invoke();
                }
                break;
            case "startup":
                SetStartupEnabled(true);
                break;
            case "screen":
                OpenUri("ms-settings:privacy");
                break;
            case "firewall":
                OpenUri("ms-settings:windowsdefender");
                break;
            default:
                OpenUri("ms-settings:privacy");
                break;
        }
    }

    private static void OpenUri(string uri)
    {
        try
        {
            Process.Start(new ProcessStartInfo(uri) { UseShellExecute = true });
        }
        catch
        {
            // Ignore shell open errors on stripped SKUs.
        }
    }

    private static bool ProbeScreenCapture()
    {
        try
        {
            using var bmp = new Bitmap(1, 1);
            using var g = Graphics.FromImage(bmp);
            g.CopyFromScreen(0, 0, 0, 0, new Size(1, 1));
            return true;
        }
        catch
        {
            return false;
        }
    }

    private void RunCli(string[] args, string done)
    {
        var bin = Paths.Binary;
        if (bin == null)
        {
            LastMessage = "找不到 exe.exe";
            StateChanged?.Invoke();
            return;
        }
        try
        {
            var psi = new ProcessStartInfo(bin)
            {
                CreateNoWindow = true,
                UseShellExecute = false,
                RedirectStandardOutput = true,
                RedirectStandardError = true,
                StandardOutputEncoding = Encoding.UTF8,
                StandardErrorEncoding = Encoding.UTF8,
            };
            foreach (var arg in args) psi.ArgumentList.Add(arg);
            using var proc = Process.Start(psi);
            if (proc == null) return;
            var output = proc.StandardOutput.ReadToEnd() + proc.StandardError.ReadToEnd();
            proc.WaitForExit(15000);
            LastMessage = proc.ExitCode == 0 ? done : $"失败：{output.Trim()}";
        }
        catch (Exception ex)
        {
            LastMessage = $"失败：{ex.Message}";
        }
        ReloadConfig();
        RefreshStats();
    }

    private void OnExited(Process proc)
    {
        var code = proc.ExitCode;
        _child = null;
        IsRunning = false;
        LastExit = $"退出码 {code}";
        AppendLog($"exited with {code}");
        StateChanged?.Invoke();

        if (_stopping || NeedsHandover) return;
        _restarts++;
        var delay = Math.Min(_restarts * 2, 20);
        AppendLog($"unexpected exit; restarting in {delay}s");
        Task.Delay(TimeSpan.FromSeconds(delay)).ContinueWith(_ =>
        {
            if (!_stopping && !IsRunning && !NeedsHandover) StartDevice();
        });
    }

    private void AppendLog(string line)
    {
        var stamp = DateTimeOffset.Now.ToString("HH:mm:ss");
        lock (_logSync)
        {
            _lines.Add($"{stamp} {line}");
            if (_lines.Count > 500) _lines.RemoveRange(0, _lines.Count - 500);
        }
        AppLog.Write(line);
        if (line.Contains("already owns this address", StringComparison.Ordinal))
        {
            NeedsHandover = true;
        }
        if (line.Contains("result delivered", StringComparison.Ordinal)
            || line.Contains("rejected a call", StringComparison.Ordinal)
            || line.Contains("trust reloaded", StringComparison.Ordinal))
        {
            ReloadConfig();
            RefreshStats();
        }
        StateChanged?.Invoke();
    }

    private static List<string> ParseArray(string key, string text)
    {
        var match = Regex.Match(text, $@"{Regex.Escape(key)}\s*=\s*\[([^\]]*)\]");
        if (!match.Success) return [];
        return Regex.Matches(match.Groups[1].Value, "\"([^\"]+)\"")
            .Select(m => m.Groups[1].Value)
            .ToList();
    }

    private static string? ParseValue(string key, string text)
    {
        var match = Regex.Match(text, $@"{Regex.Escape(key)}\s*=\s*""([^""]+)""");
        return match.Success ? match.Groups[1].Value : null;
    }

    private static DeviceConfig? ParseDevice(string text)
    {
        var secret = ParseValue("secret", text);
        if (secret == null) return null;
        return new DeviceConfig
        {
            Secret = secret,
            Endpoints = ParseArray("endpoints", text),
            Trust = ParseArray("trust", text),
        };
    }

    private static CallerConfig? ParseCaller(string text)
    {
        var secret = ParseValue("secret", text);
        if (secret == null) return null;
        var devices = new Dictionary<string, string>();
        var match = Regex.Match(text, @"(?s)\[devices\](.*)$");
        if (match.Success)
        {
            foreach (var rawLine in match.Groups[1].Value.Split('\n'))
            {
                var line = rawLine.Trim();
                if (string.IsNullOrEmpty(line) || line.StartsWith('#')) continue;
                var kv = Regex.Match(line, @"^([A-Za-z0-9_.-]+)\s*=\s*""([^""]+)""");
                if (kv.Success && Base58.IsAddress(kv.Groups[2].Value))
                {
                    devices[kv.Groups[1].Value] = kv.Groups[2].Value;
                }
            }
        }
        return new CallerConfig
        {
            Secret = secret,
            Endpoints = ParseArray("endpoints", text),
            ToolPrefix = ParseValue("tool_prefix", text) ?? "exe",
            Devices = devices,
        };
    }
}
