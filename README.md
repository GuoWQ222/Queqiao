<p align="center">
  <img src="docs/images/logo.png" alt="" width="120">
</p>

<h1 align="center">Queqiao</h1>

<p align="center"><strong>English</strong> · <a href="README.zh-CN.md">简体中文</a></p>

<p align="center">
  <b>Remote control for your own computers, from your computer or your phone.</b><br>
  Log in, see your devices, and control any of them from another. Devices prefer a direct connection and can also connect through a relay server.
</p>

<p align="center">
  <img src="https://img.shields.io/badge/platforms-Windows%20%7C%20Linux%20%7C%20macOS%20%7C%20Android%20%7C%20iOS%20%7C%20HarmonyOS-3D5FAE" alt="Platforms: Windows, Linux, macOS, Android, iOS, HarmonyOS">
  <img src="https://img.shields.io/badge/written%20in-Rust-E3B45A?logo=rust&logoColor=white" alt="Written in Rust">
  <img src="https://img.shields.io/badge/languages-English%20%7C%20%E7%AE%80%E4%BD%93%E4%B8%AD%E6%96%87-2FBF71" alt="English and Simplified Chinese">
  <img src="https://img.shields.io/badge/license-all%20rights%20reserved-141A3B" alt="License: all rights reserved">
</p>

<p align="center">
  <img src="docs/images/main-window.png" alt="Queqiao's main window: the account's devices, one of them being controlled by another device" width="760">
</p>

<p align="center"><i>Named after the magpie bridge (鹊桥) of the Qixi legend, which joins two people across the Milky Way.</i></p>

---

**What's new in 0.4.0**

On phones and tablets, long-press to drag, tap with two fingers to right-click, and create custom keyboard shortcuts. Smart Mouse gives you finer control over camera movement in games. Queqiao now remembers Super Screen and scaling settings for each display. Direct connections and recovery on unstable networks have also improved. [See all changes](https://github.com/GuoWQ222/Queqiao/releases/tag/v0.4.0)

## Contents

- [Features](#features)
- [Getting started](#getting-started)
- [Compatibility](#compatibility)
- [Questions & Feedback](#questions--feedback)
- [License](#license)

---

## Features

### Latency

<img src="docs/images/relay-server-locations.png" width="900" alt="8 relay servers in 6 cities. Beijing, Shanghai, Guangzhou, Chengdu and the first Hong Kong server each have a peak bandwidth of 200 Mbps. Hong Kong2 and both Los Angeles servers are China Optimized and each has 200 Mbps of bandwidth.">

<img src="docs/images/latency.png" width="900" alt="Direct P2P latency is 7 ms over Wi-Fi on the same LAN, 10 ms over Wi-Fi on LANs in different areas, and 35 ms between a 4G/5G phone hotspot and a PC on Wi-Fi. From a LAN in Beijing, latency is 38 ms to the Hong Kong2 relay and 160 ms to the Los Angeles relay.">

<table>
  <tr>
    <td width="33%" valign="top">
      <h4>🔗 Connect anywhere</h4>
      Direct peer-to-peer connections across networks (NAT traversal, IPv4 and IPv6). When a direct connection is unavailable, the session uses a relay server. Port mapping reaches a port of your other PC (SSH, a web page) through the session.
    </td>
    <td width="33%" valign="top">
      <h4>🎞️ Sharp, fast picture</h4>
      Hardware encoding on NVIDIA, Intel and AMD GPUs: H.264, H.265 (with 4:4:4 colour and 10-bit) and AV1, with adaptive bitrate. A software fallback runs on any PC. The controlled PC's resolution can be set for the session, and goes back afterwards. Super Screen gives it a virtual screen at the size you choose, drawn at full sharpness (Windows; Linux with GNOME; macOS).
    </td>
    <td width="33%" valign="top">
      <h4>🌐 Relay Servers</h4>
      Seven relay servers are available. Beijing, Shanghai, Guangzhou and Chengdu each host one, with about 5–20 ms of latency within mainland China.<br>
      The one in Hong Kong is about 10–45 ms from mainland China.<br>
      The two in Los Angeles, USA, provide about 150 ms of latency when one device is in mainland China and the other is abroad.
    </td>
  </tr>
  <tr>
    <td valign="top">
      <h4>📁 Files and clipboard</h4>
      A two-pane file transfer window (new folder, rename, delete, folder size), drag and drop, and text, images and files through the clipboard, both ways.
    </td>
    <td valign="top">
      <h4>🤝 Help someone</h4>
      Help a person on another account with their help ID and code. They see who is helping and can end it at any time.
    </td>
    <td valign="top">
      <h4>🔒 Security first</h4>
      Signed signalling between device keys, a pinned server certificate, consent on the controlled computer, a privacy screen and encrypted saved logins.
    </td>
  </tr>
</table>

---

## Getting started

<table>
  <tr>
    <td width="300" valign="top"><img src="docs/images/login.png" alt="The login window" width="280"></td>
    <td valign="top">

1. **Sign up or log in.** Open Queqiao. New here? Choose **No account yet? Create one**, pick a user name and type the password twice. Otherwise log in with your user name and password.
2. **Add your computers.** Install Queqiao on each computer and log in with the same account. Each one appears in **My devices**.
3. **Connect.** Choose a device and press **Connect**. If another of your devices is controlling it, you are asked whether to take control, and the other session ends only if you confirm.
4. **Use the session.** The session bar at the top opens the **control center** (picture, sound, screens, input, tools), the **file transfer** window, full screen and **End**.
5. **Help someone.** They choose *Let someone help me* and read you their help ID and code. You enter them under **Help someone**.

</td>
  </tr>
</table>

Sessions on a phone work the same way. Choose a device and tap **Connect**. Tap or drag to move the pointer, or switch to mouse mode. Use the floating ball for the keyboard, keys and tools.

---

## Compatibility

### Platforms

| Platform | Versions | Control other devices | Be controlled |
|---|---|:---:|:---:|
| **Windows** | Windows 10 (1809 or later), Windows 11; x64 | ✅ | ✅ including the sign-in screen, with the service |
| **Linux** | glibc 2.31 or later (Ubuntu 20.04+, Debian 11+, Fedora 32+); x86_64 | ✅ | ✅ on X11 and Wayland (Wayland needs PipeWire 0.3: Ubuntu 22.04+), including the sign-in screen, with the service |
| **macOS** (Beta) | macOS 12.3 or later; Apple silicon and Intel | ✅ | ✅ including the lock screen |
| **Android** | Android 8.0 or later | ✅ | ❌ Not supported |
| **iOS / iPadOS** | iOS 15 or later | ✅ | ❌ Not supported |
| **HarmonyOS NEXT** | HarmonyOS 5 (API 12) or later | ✅ | ❌ Not supported |

On a Mac, the installer is not yet notarized by Apple. If macOS says it cannot verify the developer, choose
**Open Anyway** in **System Settings › Privacy & Security**. To be controlled, Queqiao needs a few macOS permissions
(Screen Recording, Accessibility and others): **Settings › System permissions** lists them, and **Allow all...**
opens each missing one in System Settings.

On Windows, the installer also installs **VB-CABLE**, a virtual audio cable by VB-Audio, where the PC has none, so
that a microphone sent in a session is heard there (it keeps your default speakers and microphone as they were).
The origin of VB-CABLE: [www.vb-cable.com](https://www.vb-cable.com). VB-CABLE is a donationware, all participations
are welcome.

### Linux desktops (Beta)

| Session | Screen and input |
|---|---|
| X11 (any desktop) | ✅ MIT-SHM capture, XTest input |
| Wayland: GNOME | ✅ through GNOME's own remote desktop and screen cast, every monitor and Super Screen, with no GNOME prompt (Queqiao's own permissions decide). The desktop portal is the fallback |
| Wayland: wlroots (Sway and others) | ✅ screen through the desktop portal, input through the compositor's virtual pointer and keyboard |
| Wayland: KDE Plasma | ⚠️ Unstable, untested |

During a regular control session, use **+** to add up to three displays alongside the original screens. Drag a tab out to view screens side by side. Use **×** to remove a display you added. Disconnecting or enabling Super Screen removes the session’s additional displays. X11 requires a free virtual or locally reserved output. Wayland requires the Queqiao compositor or GNOME Mutter with virtual monitor support. Adding screens is unavailable during temporary assistance, at sign-in, or when using only the desktop portal.

### Graphics and codecs

Queqiao automatically selects a video format that both ends support. You can also choose one in the session's control center. Available formats depend on the GPU model and driver.

| Platform | GPU vendor | Encoding (controlled computer) | Decoding (controller) |
|---|---|---|---|
| **Windows** | NVIDIA | NVENC (H.264, H.265, AV1) | NVDEC (H.264, H.265) |
| **Windows** | Intel | Quick Sync / oneVPL (H.264, H.265) | oneVPL (H.264, H.265) |
| **Windows** | AMD | AMF (H.264, H.265) | AMF (H.264, H.265) |
| **Windows** | Any vendor | Media Foundation (H.264, H.265, AV1) | Media Foundation (H.264, H.265, AV1) |
| **Linux** | NVIDIA | NVENC (H.264, H.265, AV1) | NVDEC (H.264, H.265, AV1) |
| **Linux** | Intel, AMD and others | SVT-AV1 (AV1, software, 8 or more CPU threads), OpenH264 (H.264, software) | OpenH264 (H.264, software) |
| **macOS** | Apple silicon and Intel | VideoToolbox (H.264, H.265) | VideoToolbox (H.264, H.265) |

On Windows, AV1 decoding uses Media Foundation across vendors. All desktop platforms can encode and decode H.264 on the CPU with OpenH264.

Mobile controllers use the system decoder on Android (MediaCodec) and iOS/iPadOS (VideoToolbox).

#### Colour

| Session codec | Chroma sampling and bit depth |
|---|---|
| H.264 | 4:2:0, 8-bit |
| H.265 (NVIDIA NVENC/NVDEC, Intel oneVPL) | 4:2:0 or 4:4:4, each at 8 or 10 bits |
| H.265 (AMD AMF) | 4:2:0, 8 or 10 bits |
| H.265 (Windows Media Foundation) | 4:2:0, 8-bit |
| AV1 | 4:2:0, 8-bit |

Desktop video uses limited-range BT.709. When both ends support it, you can enable H.265 4:4:4 in the session's control center to preserve the edges of small coloured text and fine lines.

### Network

Direct connections work across most home and office networks, over IPv4 or IPv6. When no direct path exists, for
example behind a phone's hotspot, the session is relayed through your server. Proxies and VPN adapters on the
computer are bypassed for the server connection.

---

## Questions & Feedback

- **Questions, problems and ideas:** open an [issue](https://github.com/GuoWQ222/Queqiao/issues). For a problem, include what you did, what happened, your system and Queqiao's version (`queqiao-agent --version`).
- Follow the [Queqiao Telegram channel](https://t.me/Queqiaolink) for updates or join [Queqiao Chat](https://t.me/+EmCu4csdMnZiYmQ1) to ask questions and share tips.
- On QQ, search for the group **鹊桥交流群**.

---

## License

Copyright © 2026 GuoWQ222. **All rights reserved. Infringement may result in legal action.**

You may download, install and run Queqiao for your own use. Redistribution or sale of any part of Queqiao
requires the copyright holder's prior written permission. This covers free redistribution, download mirrors
and sales of Queqiao on its own or bundled with a paid product. It applies to original and modified versions. See [LICENSE](LICENSE).

The third-party parts (a patched sctp-proto, bindings generated from NVIDIA's, Intel's and AMD's MIT-licensed
headers, and the crates compiled in) keep their own licences: see [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
