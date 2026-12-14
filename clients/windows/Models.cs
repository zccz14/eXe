using System.Text.Json.Serialization;

namespace ExeApp;

internal sealed class DeviceConfig
{
    public required string Secret { get; init; }
    public required List<string> Endpoints { get; init; }
    public required List<string> Trust { get; init; }
    public string? Address => Base58.AddressFromSecret(Secret);
}

internal sealed class CallerConfig
{
    public required string Secret { get; init; }
    public required List<string> Endpoints { get; init; }
    public required string ToolPrefix { get; init; }
    public required Dictionary<string, string> Devices { get; init; }
    public string? Address => Base58.AddressFromSecret(Secret);
}

internal sealed class AuditTotals
{
    [JsonPropertyName("all")] public ulong All { get; set; }
    [JsonPropertyName("ok")] public ulong Ok { get; set; }
    [JsonPropertyName("failed")] public ulong Failed { get; set; }
    [JsonPropertyName("cancelled")] public ulong Cancelled { get; set; }
    [JsonPropertyName("rejected")] public ulong Rejected { get; set; }
    [JsonPropertyName("last_24h")] public ulong Last24h { get; set; }
    [JsonPropertyName("last_7d")] public ulong Last7d { get; set; }
    [JsonPropertyName("avg_duration_ms")] public ulong AvgDurationMs { get; set; }
}

internal sealed class ToolStat
{
    [JsonPropertyName("tool")] public string Tool { get; set; } = "";
    [JsonPropertyName("total")] public ulong Total { get; set; }
    [JsonPropertyName("ok")] public ulong Ok { get; set; }
    [JsonPropertyName("failed")] public ulong Failed { get; set; }
    [JsonPropertyName("cancelled")] public ulong Cancelled { get; set; }
    [JsonPropertyName("avg_duration_ms")] public ulong AvgDurationMs { get; set; }
    public string Summary => $"总 {Total} · 成功 {Ok} · 失败 {Failed} · 均 {AvgDurationMs}ms";
}

internal sealed class CallerStat
{
    [JsonPropertyName("caller")] public string Caller { get; set; } = "";
    [JsonPropertyName("total")] public ulong Total { get; set; }
    [JsonPropertyName("ok")] public ulong Ok { get; set; }
    [JsonPropertyName("failed")] public ulong Failed { get; set; }
    [JsonPropertyName("cancelled")] public ulong Cancelled { get; set; }
    [JsonPropertyName("rejected")] public ulong Rejected { get; set; }
    [JsonPropertyName("last_seen")] public ulong LastSeen { get; set; }
    public string ShortCaller => Base58.Short(Caller);
    public string Summary => $"总 {Total} · 成功 {Ok} · 拒绝 {Rejected}";
}

internal sealed class CallRecord
{
    [JsonPropertyName("ts")] public ulong Ts { get; set; }
    [JsonPropertyName("call_id")] public string CallId { get; set; } = "";
    [JsonPropertyName("caller")] public string Caller { get; set; } = "";
    [JsonPropertyName("tool")] public string Tool { get; set; } = "";
    [JsonPropertyName("outcome")] public string Outcome { get; set; } = "";
    [JsonPropertyName("duration_ms")] public ulong DurationMs { get; set; }
    [JsonPropertyName("code")] public string? Code { get; set; }
    [JsonPropertyName("detail")] public string? Detail { get; set; }

    public string TimeText => FormatTs(Ts);
    public string ShortCaller => Base58.Short(Caller);
    public string ToolDisplay => string.IsNullOrEmpty(Tool) ? "—" : Tool;
    public string OutcomeLabel => Outcome switch
    {
        "ok" => "成功",
        "failed" => "失败",
        "cancelled" => "取消",
        "rejected" => "拒绝",
        _ => Outcome,
    };
    public string Note => Code ?? Detail ?? "";

    public static string FormatTs(ulong ts) =>
        ts == 0 ? "-" : DateTimeOffset.FromUnixTimeSeconds((long)ts).ToLocalTime().ToString("MM-dd HH:mm:ss");
}

internal sealed class AuthRecord
{
    [JsonPropertyName("ts")] public ulong Ts { get; set; }
    [JsonPropertyName("action")] public string Action { get; set; } = "";
    [JsonPropertyName("address")] public string Address { get; set; } = "";
    [JsonPropertyName("source")] public string Source { get; set; } = "";

    public string ActionLabel => Action == "grant" ? "授权" : "撤销";
    public string TimeText => CallRecord.FormatTs(Ts);
}

internal sealed class StatsReport
{
    [JsonPropertyName("generated_at")] public ulong GeneratedAt { get; set; }
    [JsonPropertyName("totals")] public AuditTotals Totals { get; set; } = new();
    [JsonPropertyName("by_tool")] public List<ToolStat> ByTool { get; set; } = [];
    [JsonPropertyName("by_caller")] public List<CallerStat> ByCaller { get; set; } = [];
    [JsonPropertyName("recent_calls")] public List<CallRecord> RecentCalls { get; set; } = [];
    [JsonPropertyName("auth_events")] public List<AuthRecord> AuthEvents { get; set; } = [];
}

internal sealed class PermissionCheckItem
{
    public required string Id { get; init; }
    public required string Title { get; init; }
    public required string Detail { get; init; }
    public required bool Granted { get; init; }
    public required string StatusText { get; init; }
    public required string ActionLabel { get; init; }
    public string Badge => Granted ? "✓ 正常" : "! 待处理";
}

internal sealed class TrustRow
{
    public required string Address { get; init; }
    public required string StatsText { get; init; }
}

internal sealed class McpDeviceRow
{
    public required string Label { get; init; }
    public required string Address { get; init; }
}
