import { createContext, useContext, useMemo, useState, type ReactNode } from "react";

export type Lang = "zh" | "en";

const copy = {
  zh: {
    devices_title: "设备",
    devices_intro: "云端只能投递信封，不能命令。每一次执行都由设备本地固定的地址验证签名。",
    add_title: "添加设备",
    add_body: "在电脑或手机上打开 eXe 客户端复制本机地址（无头服务器运行下方命令后执行 exe），把地址填到这里即可，不需要配对码。",
    device_address: "设备地址",
    book_note: "这份名单只存在这个浏览器里：云端不保存它，设备也看不到它。设备只按自己 trust 里的地址决定执不执行。",
    label_device: "备注名",
    add_device: "添加",
    no_devices: "还没有设备。",
    devices_error: "读取失败：中继不可达，或这台机器的时钟偏差过大。",
    console_address: "本控制台地址",
    console_address_body: "在桌面或手机客户端的信任列表里粘贴这个地址（或在终端执行下方命令）。私钥只在这个浏览器里：换浏览器、清站点数据都会得到新地址，历史结果也就解不开了。",
    relay_unreachable: "连不上中继，或本机时钟与中继相差超过 5 分钟。",
    copy: "复制",
    copied: "已复制",
    download_title: "下载客户端",
    download_body: "个人电脑推荐原生桌面客户端（系统托盘 + 控制面板），手机端提供 Android APK 与 iOS 未签名 IPA，服务器或容器使用无头 CLI。",
    download_desktop_heading: "原生桌面客户端（默认推荐 · 托盘与控制面板）",
    download_mobile_heading: "移动端原生客户端（Android APK · iOS 未签名 IPA）",
    download_cli_heading: "无头 CLI（服务器 / 容器）",
    download_fallback: "在 GitHub 上查看最新 Release",
    download_empty: "还没有发布任何版本。",
    download_hint: "下载由 GitHub Release 提供。",
    never_seen: "尚未上线",
    attachment_hint: "这个结果比一行还大，完整内容密封存放在中继里。",
    attachment_load: "载入完整结果",
    attachment_failed: "载入失败：附件缺失，或它封给了别的地址。",
    local_history: "本机留存",
    local_history_body: "中继在结果被取走后就删掉了这条调用；下面这些是本浏览器自己留的副本。换浏览器或清站点数据就没了。",
    online: "在线",
    offline: "离线",
    send_call: "发起调用",
    tool_name: "工具名",
    arguments: "参数",
    run: "执行",
    calls: "调用记录",
    no_calls: "还没有调用。",
    cancel: "取消",
    forget_device: "从本机移除",
    not_in_book: "这台设备不在本机名单里。",
    last_seen: "最后在线",
    policy_note: "签名来自你信任的地址就会执行；云端看不到工具与参数。支持 shell、view_image、diagnostics（浏览器与桌面自动化通过 shell 调用 agent-browser / agent-desktop）。",
    sent: "已排队",
    received: "已收到",
    succeeded: "成功",
    failed: "失败",
    cancelled: "已取消",
    expired_state: "已过期",
    lost: "结果未知",
    device_not_registered: "这台设备还没有向中继报到，所以投递会被拒绝。请确认 eXe 客户端（桌面 / 手机 / CLI）正在运行，且本控制台地址已加入它的信任列表。",
    run_started: "本次进程",
    language: "语言",
    sealed_call: "（密封）",
  },
  en: {
    devices_title: "Devices",
    devices_intro: "The relay may deliver envelopes, never commands. Every execution verifies against an address pinned on the device.",
    add_title: "Add a device",
    add_body: "Open the eXe desktop or mobile app to copy the device address (or install and run exe on headless servers), then paste it here — there is no pairing code.",
    device_address: "Device address",
    book_note: "This list lives in this browser only: the relay does not keep it, and no device can see it. A device decides by the addresses in its own trust list.",
    label_device: "Label",
    add_device: "Add",
    no_devices: "No devices yet.",
    devices_error: "Could not load: the relay is unreachable, or this machine's clock is off by more than five minutes.",
    console_address: "This console's address",
    console_address_body: "Paste this address into the desktop or mobile app's trust list (or run the command below on CLI). The key only exists in this browser: another browser, or cleared site data, is a new address — and old results stay sealed.",
    relay_unreachable: "The relay is unreachable, or this clock is more than five minutes off.",
    copy: "Copy",
    copied: "Copied",
    download_title: "Download the client",
    download_body: "Use the native desktop app on personal computers, Android APK or unsigned iOS IPA on mobile devices, and the headless CLI on servers or containers.",
    download_desktop_heading: "Native Desktop Client (Default · Tray & Control Panel)",
    download_mobile_heading: "Native Mobile Clients (Android APK · iOS Unsigned IPA)",
    download_cli_heading: "Headless CLI (Servers / Containers)",
    download_fallback: "Open the latest release on GitHub",
    download_empty: "No release has been published yet.",
    download_hint: "Downloads are served from GitHub Releases.",
    never_seen: "never seen",
    attachment_hint: "This result was larger than one row; the full content is stored sealed on the relay.",
    attachment_load: "Load full result",
    attachment_failed: "Could not load it: the attachment is gone, or it was sealed to another address.",
    local_history: "Kept in this browser",
    local_history_body: "The relay deleted these calls once the result was picked up; these copies live here. Switching browsers or clearing site data loses them.",
    online: "online",
    offline: "offline",
    send_call: "Send a call",
    tool_name: "Tool name",
    arguments: "Arguments",
    run: "Run",
    calls: "Calls",
    no_calls: "No calls yet.",
    cancel: "Cancel",
    forget_device: "Forget here",
    not_in_book: "This device is not in the browser book.",
    last_seen: "Last seen",
    policy_note: "A signature from an address you trust runs. The relay never sees the tool or its arguments; supports shell, view_image, and diagnostics (use agent-browser and agent-desktop via shell for browser and desktop automation).",
    sent: "queued",
    received: "received",
    succeeded: "succeeded",
    failed: "failed",
    cancelled: "cancelled",
    expired_state: "expired",
    lost: "unknown",
    device_not_registered: "This device has never checked in with the relay, so calls are refused. Make sure the eXe client (desktop, mobile, or CLI) is running and trusts this console address.",
    run_started: "running since",
    language: "Language",
    sealed_call: "(sealed)",
  },
} as const;

export type CopyKey = keyof (typeof copy)["zh"];

export const statusCopy = {
  queued: "sent",
  received: "received",
  succeeded: "succeeded",
  failed: "failed",
  cancelled: "cancelled",
  expired: "expired_state",
  lost: "lost",
} as const satisfies Record<string, CopyKey>;

const LanguageContext = createContext<{ lang: Lang; setLang: (lang: Lang) => void }>({ lang: "zh", setLang: () => {} });

export function LanguageProvider({ children }: { children: ReactNode }) {
  const [lang, setLang] = useState<Lang>(() => (localStorage.getItem("exe.lang") as Lang) || "zh");
  const value = useMemo(
    () => ({
      lang,
      setLang: (next: Lang) => {
        localStorage.setItem("exe.lang", next);
        setLang(next);
      },
    }),
    [lang],
  );
  return <LanguageContext.Provider value={value}>{children}</LanguageContext.Provider>;
}

export function useLang() {
  return useContext(LanguageContext);
}

export function useCopy() {
  const { lang } = useLang();
  return (key: CopyKey) => copy[lang][key];
}
