import { useQuery } from "@tanstack/react-query";
import { DownloadIcon, MonitorIcon, SmartphoneIcon, TerminalIcon } from "lucide-react";
import { apiUrl, publicApi, type LatestRelease } from "../api";
import { useCopy } from "../i18n";
import { Card } from "../ui";

const DESKTOP_APPS = [
  { target: "aarch64-apple-darwin", label: "macOS Apple Silicon", stack: "SwiftUI · .app", ext: "zip" },
  { target: "x86_64-apple-darwin", label: "macOS Intel", stack: "SwiftUI · .app", ext: "zip" },
  { target: "x86_64-pc-windows-msvc", label: "Windows x86_64", stack: "C# WPF · Fluent", ext: "zip" },
  { target: "x86_64-unknown-linux-gnu", label: "Linux x86_64", stack: "GTK4 · libadwaita", ext: "tar.gz" },
] as const;

const MOBILE_APPS = [
  { name: "exe-app-android-aarch64.apk", label: "Android arm64", stack: "Kotlin · APK" },
  { name: "exe-app-ios-aarch64.ipa", label: "iOS arm64", stack: "SwiftUI · Unsigned IPA" },
] as const;

const CLI_TARGETS = [
  { target: "aarch64-apple-darwin", label: "macOS Apple Silicon", ext: "tar.gz" },
  { target: "x86_64-apple-darwin", label: "macOS Intel", ext: "tar.gz" },
  { target: "x86_64-unknown-linux-gnu", label: "Linux x86_64", ext: "tar.gz" },
  { target: "aarch64-unknown-linux-gnu", label: "Linux arm64", ext: "tar.gz" },
  { target: "x86_64-pc-windows-msvc", label: "Windows x86_64", ext: "zip" },
] as const;

function size(bytes: number): string {
  if (bytes >= 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  return `${Math.max(1, Math.round(bytes / 1024))} KB`;
}

/** Downloads come from the relay, which resolves the latest GitHub Release. */
export function DownloadCard() {
  const t = useCopy();
  const releases = useQuery({
    queryKey: ["releases"],
    queryFn: () => publicApi<LatestRelease>("/api/releases/latest"),
    retry: 0,
    staleTime: 60_000,
  });
  const data = releases.data;
  const assets = data?.assets ?? [];
  const assetByName = (name: string) => assets.find((asset) => asset.name === name);
  const availableApps = DESKTOP_APPS.filter((item) => assetByName(`exe-app-${item.target}.${item.ext}`));
  const availableMobile = MOBILE_APPS.filter((item) => assetByName(item.name));
  const availableCli = CLI_TARGETS.filter((item) => assetByName(`exe-${item.target}.${item.ext}`));

  return (
    <Card className="space-y-4">
      <div className="flex items-center gap-2 text-sm font-medium">
        <DownloadIcon className="size-4" />
        {t("download_title")}
        {data?.version && <span className="text-xs font-normal text-muted-foreground">v{data.version}</span>}
      </div>
      <p className="text-sm text-muted-foreground">{t("download_body")}</p>

      {availableApps.length > 0 && (
        <div className="space-y-2">
          <div className="flex items-center gap-1.5 text-xs font-medium text-foreground">
            <MonitorIcon className="size-3.5" />
            {t("download_desktop_heading")}
          </div>
          <div className="flex flex-wrap gap-2">
            {availableApps.map(({ target, label, stack, ext }) => {
              const archive = assetByName(`exe-app-${target}.${ext}`)!;
              const checksum = assetByName(`${archive.name}.sha256`);
              return (
                <div key={target} className="flex min-w-[12.5rem] flex-col gap-1 rounded-lg border border-foreground/20 bg-muted/30 px-3 py-2.5">
                  <a className="text-sm font-medium hover:underline" href={apiUrl(archive.url)}>
                    {label}
                  </a>
                  <span className="text-xs text-muted-foreground">
                    {stack} · {size(archive.size)}
                  </span>
                  {checksum && (
                    <a className="text-xs text-muted-foreground underline underline-offset-2" href={apiUrl(checksum.url)}>
                      SHA-256
                    </a>
                  )}
                </div>
              );
            })}
          </div>
        </div>
      )}

      {availableMobile.length > 0 && (
        <div className="space-y-2">
          <div className="flex items-center gap-1.5 text-xs font-medium text-foreground">
            <SmartphoneIcon className="size-3.5" />
            {t("download_mobile_heading")}
          </div>
          <div className="flex flex-wrap gap-2">
            {availableMobile.map(({ name, label, stack }) => {
              const archive = assetByName(name)!;
              const checksum = assetByName(`${archive.name}.sha256`);
              return (
                <div key={name} className="flex min-w-[12.5rem] flex-col gap-1 rounded-lg border border-foreground/20 bg-muted/30 px-3 py-2.5">
                  <a className="text-sm font-medium hover:underline" href={apiUrl(archive.url)}>
                    {label}
                  </a>
                  <span className="text-xs text-muted-foreground">
                    {stack} · {size(archive.size)}
                  </span>
                  {checksum && (
                    <a className="text-xs text-muted-foreground underline underline-offset-2" href={apiUrl(checksum.url)}>
                      SHA-256
                    </a>
                  )}
                </div>
              );
            })}
          </div>
        </div>
      )}

      {availableCli.length > 0 ? (
        <div className="space-y-2">
          <div className="flex items-center gap-1.5 text-xs font-medium text-muted-foreground">
            <TerminalIcon className="size-3.5" />
            {t("download_cli_heading")}
          </div>
          <div className="flex flex-wrap gap-2">
            {availableCli.map(({ target, label, ext }) => {
              const archive = assetByName(`exe-${target}.${ext}`)!;
              const checksum = assetByName(`${archive.name}.sha256`);
              return (
                <div key={target} className="flex min-w-[11rem] flex-col gap-1 rounded-lg border border-border px-3 py-2">
                  <a className="text-sm font-medium hover:underline" href={apiUrl(archive.url)}>
                    {label}
                  </a>
                  <span className="text-xs text-muted-foreground">{size(archive.size)}</span>
                  {checksum && (
                    <a className="text-xs text-muted-foreground underline underline-offset-2" href={apiUrl(checksum.url)}>
                      SHA-256
                    </a>
                  )}
                </div>
              );
            })}
          </div>
        </div>
      ) : (
        availableApps.length === 0 && availableMobile.length === 0 && (
          <div className="space-y-1 text-sm">
            <p className="text-muted-foreground">
              {releases.isLoading ? "…" : data?.configured ? t("download_empty") : t("download_hint")}
            </p>
            <a className="underline underline-offset-4" href={data?.release_url ?? "https://github.com/zccz14/eXe/releases/latest"}>
              {t("download_fallback")}
            </a>
          </div>
        )
      )}
    </Card>
  );
}
