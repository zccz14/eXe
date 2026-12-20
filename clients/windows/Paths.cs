using System.IO;
using System.Text;

namespace ExeApp;

internal static class Paths
{
    public static string ConfigDir
    {
        get
        {
            var env = Environment.GetEnvironmentVariable("EXE_CONFIG_DIR");
            if (!string.IsNullOrWhiteSpace(env)) return env;
            var appData = Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData);
            if (!string.IsNullOrWhiteSpace(appData)) return Path.Combine(appData, "exe");
            return Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.UserProfile), ".config", "exe");
        }
    }

    public static string DeviceConfig => Path.Combine(ConfigDir, "config.toml");
    public static string CallerConfig => Path.Combine(ConfigDir, "mcp.toml");

    public static string AppLog
    {
        get
        {
            var local = Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
            var dir = Path.Combine(local, "eXe");
            Directory.CreateDirectory(dir);
            return Path.Combine(dir, "app.log");
        }
    }

    public static string? Binary
    {
        get
        {
            var env = Environment.GetEnvironmentVariable("EXE_BINARY");
            if (!string.IsNullOrWhiteSpace(env) && File.Exists(env) && !IsSelfExecutable(env)) return env;

            // Keep the bundled CLI core in a `bin` subdirectory so `exe.exe`
            // never collides with the GUI `eXe.exe` on case-insensitive NTFS.
            var bundled = Path.Combine(AppContext.BaseDirectory, "bin", "exe.exe");
            if (File.Exists(bundled) && !IsSelfExecutable(bundled)) return bundled;

            var localInstall = Path.Combine(
                Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
                "exe", "exe.exe");
            if (File.Exists(localInstall) && !IsSelfExecutable(localInstall)) return localInstall;

            return FindOnPath("exe.exe", excludeSelf: true);
        }
    }

    public static string? FindCompanion(string name)
    {
        foreach (var ext in new[] { ".exe", ".cmd", "" })
        {
            var found = FindOnPath(name + ext);
            if (found != null) return found;
        }
        return null;
    }

    private static bool IsSelfExecutable(string candidate)
    {
        var self = Environment.ProcessPath;
        if (string.IsNullOrWhiteSpace(self)) return false;
        try
        {
            return string.Equals(
                Path.GetFullPath(candidate),
                Path.GetFullPath(self),
                StringComparison.OrdinalIgnoreCase);
        }
        catch
        {
            return false;
        }
    }

    private static string? FindOnPath(string fileName, bool excludeSelf = false)
    {
        var pathVar = Environment.GetEnvironmentVariable("PATH") ?? string.Empty;
        foreach (var dir in pathVar.Split(Path.PathSeparator, StringSplitOptions.RemoveEmptyEntries))
        {
            try
            {
                var candidate = Path.Combine(dir.Trim(), fileName);
                if (File.Exists(candidate) && (!excludeSelf || !IsSelfExecutable(candidate)))
                {
                    return candidate;
                }
            }
            catch
            {
                // Ignore malformed PATH entries.
            }
        }
        return null;
    }

    public static string? ReadText(string path) => File.Exists(path) ? File.ReadAllText(path, Encoding.UTF8) : null;
}

internal static class AppLog
{
    private static readonly object Sync = new();

    public static void Write(string text)
    {
        try
        {
            var stamp = DateTimeOffset.Now.ToString("O");
            var lines = text.Split('\n').Select(line => $"{stamp} {line.TrimEnd('\r')}");
            lock (Sync)
            {
                File.AppendAllLines(Paths.AppLog, lines, Encoding.UTF8);
            }
        }
        catch
        {
            // Logging is best-effort.
        }
    }
}

internal static class Base58
{
    private const string Alphabet = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";

    public static string Encode(ReadOnlySpan<byte> bytes)
    {
        var digits = new List<byte> { 0 };
        foreach (var b in bytes)
        {
            var carry = (int)b;
            for (var i = 0; i < digits.Count; i++)
            {
                carry += digits[i] << 8;
                digits[i] = (byte)(carry % 58);
                carry /= 58;
            }
            while (carry > 0)
            {
                digits.Add((byte)(carry % 58));
                carry /= 58;
            }
        }
        var leadingZeros = 0;
        while (leadingZeros < bytes.Length && bytes[leadingZeros] == 0) leadingZeros++;

        var sb = new StringBuilder(leadingZeros + digits.Count);
        sb.Append('1', leadingZeros);
        for (var i = digits.Count - 1; i >= 0; i--)
        {
            if (sb.Length > 0 && digits[i] == 0 && digits.Count == 1) continue;
            sb.Append(Alphabet[digits[i]]);
        }
        return sb.ToString();
    }

    public static byte[]? Decode(string text)
    {
        if (string.IsNullOrEmpty(text)) return null;
        var bytes = new List<byte> { 0 };
        foreach (var ch in text)
        {
            var idx = Alphabet.IndexOf(ch);
            if (idx < 0) return null;
            var carry = idx;
            for (var i = 0; i < bytes.Count; i++)
            {
                carry += bytes[i] * 58;
                bytes[i] = (byte)(carry & 0xff);
                carry >>= 8;
            }
            while (carry > 0)
            {
                bytes.Add((byte)(carry & 0xff));
                carry >>= 8;
            }
        }
        var zeros = 0;
        while (zeros < text.Length && text[zeros] == '1') zeros++;
        var result = new byte[zeros + bytes.Count];
        for (var i = 0; i < bytes.Count; i++)
        {
            result[zeros + i] = bytes[bytes.Count - 1 - i];
        }
        return result;
    }

    public static bool IsAddress(string text)
    {
        var raw = Decode(text);
        return raw is { Length: 32 } && Encode(raw) == text;
    }

    /// secret = base58(seed32 || pub32); the trailing 32 bytes are the Ed25519 public key.
    public static string? AddressFromSecret(string secret)
    {
        var raw = Decode(secret);
        return raw is { Length: 64 } ? Encode(raw.AsSpan(32, 32)) : null;
    }

    public static string Short(string address) =>
        address.Length > 12 ? $"{address[..6]}…{address[^4..]}" : address;
}
