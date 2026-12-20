<p align="center">
  <img src="docs/images/logo.png" alt="" width="120">
</p>

<h1 align="center">鹊桥</h1>

<p align="center"><a href="README.md">English</a> · <strong>简体中文</strong></p>

<p align="center">
  <b>用电脑或手机，远程控制自己的电脑。</b><br>
  登录后即可查看自己的设备，选择一台发起连接。设备优先直连，也支持中转服务器中转。
</p>

<p align="center">
  <img src="https://img.shields.io/badge/%E5%B9%B3%E5%8F%B0-Windows%20%7C%20Linux%20%7C%20macOS%20%7C%20Android%20%7C%20iOS%20%7C%20HarmonyOS-3D5FAE" alt="支持 Windows、Linux、macOS、Android、iOS 和 HarmonyOS">
  <img src="https://img.shields.io/badge/%E5%BC%80%E5%8F%91%E8%AF%AD%E8%A8%80-Rust-E3B45A?logo=rust&logoColor=white" alt="使用 Rust 开发">
  <img src="https://img.shields.io/badge/%E7%95%8C%E9%9D%A2%E8%AF%AD%E8%A8%80-%E8%8B%B1%E8%AF%AD%20%7C%20%E7%AE%80%E4%BD%93%E4%B8%AD%E6%96%87-2FBF71" alt="支持英文和简体中文">
  <img src="https://img.shields.io/badge/%E8%AE%B8%E5%8F%AF-%E4%BF%9D%E7%95%99%E6%89%80%E6%9C%89%E6%9D%83%E5%88%A9-141A3B" alt="保留所有权利">
</p>

<p align="center">
  <img src="docs/images/main-window-zh-CN.png" alt="鹊桥主窗口，左侧列出账号下的设备，右侧显示台式机正由家用电脑控制" width="760">
</p>

<p align="center"><i>“鹊桥”一名取自七夕传说。喜鹊在银河上架起桥，让牛郎和织女得以相会。</i></p>

---

**0.4.1 更新**

在 Windows 上拖动或切换窗口后，静止的文字会逐步变清晰。网络好转后，视频码率也能更快恢复。这一版还修复了 Windows 设置页滚动时设备列表闪烁的问题，并为手机和平板增加了手势动画，改善了重连后的画面恢复。[查看全部更新](https://github.com/GuoWQ222/Queqiao/releases/tag/v0.4.1)

## 目录

- [主要功能](#主要功能)
- [快速上手](#快速上手)
- [兼容性](#兼容性)
- [问题与反馈](#问题与反馈)
- [许可](#许可)

---

## 主要功能

### 延迟

<img src="docs/images/relay-server-locations-zh-CN.png" width="900" alt="8 台中转服务器分布在 6 座城市。北京、上海、广州、成都及香港一号的峰值带宽均为 200 Mbps。香港二号和洛杉矶的两台服务器均使用中国优化线路，每台带宽为 200 Mbps。">

<img src="docs/images/latency-zh-CN.png" width="900" alt="P2P 直连时，同一局域网内通过 Wi-Fi 连接为 7 ms，不同区域的局域网之间通过 Wi-Fi 连接为 10 ms，4G/5G 手机热点与电脑 Wi-Fi 之间为 35 ms。从北京局域网到香港 2 号中转服务器为 38 ms，到洛杉矶中转服务器为 160 ms。">

<table>
  <tr>
    <td width="33%" valign="top">
      <h4>🔗 跨网络连接</h4>
      通过 NAT 穿透建立点对点连接，支持 IPv4 和 IPv6。无法直连时，通过服务器中转。端口映射可经由会话访问另一台电脑上的端口（如 SSH、网页）。
    </td>
    <td width="33%" valign="top">
      <h4>🎞️ 高清低延迟画面</h4>
      可用 NVIDIA、Intel 和 AMD 显卡进行硬件编码。支持 H.264、H.265（含 4:4:4 色度采样和 10 位色深）、AV1 及自适应码率。没有可用的硬件编码器时，可使用软件编码。会话中可调整被控电脑的分辨率，结束后自动恢复。“超级屏幕”可在被控电脑上建立你所选大小的虚拟屏幕，画面按此分辨率清晰绘制（Windows；Linux 的 GNOME；macOS）。
    </td>
    <td width="33%" valign="top">
      <h4>🌐 中转服务器</h4>
      共 7 台中转服务器。北京、上海、广州、成都各 1 台，国内连接延迟约 5–20 ms。<br>
      香港有 1 台，与国内的连接延迟约 10–45 ms。<br>
      美国洛杉矶有 2 台，国内与海外之间的连接延迟约 150 ms。
    </td>
  </tr>
  <tr>
    <td valign="top">
      <h4>📁 文件与剪贴板</h4>
      在双栏文件传输窗口中拖放文件，可新建文件夹、重命名、删除和查看文件夹大小，也可以通过剪贴板双向传送文字、图片和文件。
    </td>
    <td valign="top">
      <h4>🤝 远程协助</h4>
      使用对方提供的帮助 ID 和验证码，即可跨账号发起协助。对方可以看到谁在协助，也可以随时结束会话。
    </td>
    <td valign="top">
      <h4>🔒 连接安全</h4>
      设备用各自的密钥为连接信令签名，并校验预先指定的服务器证书。被控端可以要求连接前征得同意，也可以启用隐私屏。保存的登录信息会加密存储。
    </td>
  </tr>
</table>

---

## 快速上手

<table>
  <tr>
    <td width="300" valign="top"><img src="docs/images/login-zh-CN.png" alt="鹊桥登录窗口" width="280"></td>
    <td valign="top">

1. **注册或登录。** 打开 Queqiao。第一次使用？选择「还没有账号？注册一个」，设置用户名并输入两次密码。已有账号则直接用用户名和密码登录。
2. **添加电脑。** 在每台电脑上安装 Queqiao，用同一账号登录。它们会出现在「我的设备」中。
3. **发起连接。** 选择目标设备，点击「连接」。如果你的另一台设备正在控制它，系统会询问是否接管，确认后才会结束原会话。
4. **使用工具栏。** 从顶部会话栏打开「控制中心」调整画面、声音、显示器和输入设置，或使用远程工具。也可以打开「文件传输」、切换全屏，或点击「结束」断开连接。
5. **帮助别人。** 请对方选择「让别人帮助我……」，把帮助 ID 和验证码告诉你。在你的设备上选择「帮助别人」，输入对方提供的信息。

</td>
  </tr>
</table>

在手机上同样是选择设备后点「连接」。轻点或拖动屏幕即可移动指针，也可以切换到鼠标模式。点击悬浮球可调出键盘、快捷键和工具。

---

## 兼容性

### 平台

| 平台 | 版本 | 作为主控端 | 作为被控端 |
|---|---|:---:|:---:|
| **Windows** | Windows 10（1809 或更高版本）、Windows 11，x64 | ✅ | ✅ 安装服务后也可访问登录界面 |
| **Linux** | glibc 2.31 或更高版本（Ubuntu 20.04+、Debian 11+、Fedora 32+），x86_64 | ✅ | ✅ 支持 X11 和 Wayland（Wayland 需要 PipeWire 0.3，即 Ubuntu 22.04+），安装服务后也可访问登录界面 |
| **macOS**（测试版） | macOS 12.3 或更高版本；Apple 芯片和 Intel | ✅ | ✅ 也可访问锁屏界面 |
| **Android** | Android 8.0 或更高版本 | ✅ | ❌ 不支持 |
| **iOS / iPadOS** | iOS 15 或更高版本 | ✅ | ❌ 不支持 |
| **HarmonyOS NEXT** | HarmonyOS 5（API 12）或更高版本 | ✅ | ❌ 不支持 |

Mac 安装包尚未经过 Apple 公证。如果 macOS 提示无法验证开发者，请在「系统设置 › 隐私与安全性」中点击「仍要打开」。
作为被控端时，鹊桥需要几项 macOS 权限（屏幕录制、辅助功能等）：「设置 › 系统权限」列出了这些权限，点击「全部允许...」会在系统设置中逐项打开尚未允许的权限。

### Linux 桌面环境（Beta）

| 会话类型 | 画面采集与输入 |
|---|---|
| X11（任意桌面） | ✅ 通过 MIT-SHM 采集画面，通过 XTest 处理输入 |
| Wayland（GNOME） | ✅ 通过 GNOME 自带的远程桌面和屏幕录制采集画面并处理输入，支持每个显示器和超级屏幕，GNOME 不会弹出询问（由 Queqiao 自己的权限设置决定）。桌面门户作为备用方式 |
| Wayland（wlroots，如 Sway） | ✅ 通过桌面门户采集画面，通过合成器的虚拟指针和键盘处理输入 |
| Wayland（KDE Plasma） | ⚠️不稳定，未测试 |

在普通控制会话中，点击顶部的「＋」可保留原屏并追加最多三块虚拟屏。将标签拖出主窗口可同时查看多块屏幕，点击新增标签旁的「×」可移除该屏。断开连接或开启超级屏幕会收回本次新增的屏幕。X11 需要空闲的虚拟输出或本机预留的输出。Wayland 需要鹊桥自带的合成器或支持虚拟显示器的 GNOME Mutter。仅通过桌面门户连接、临时远程帮助和登录界面均不提供加屏功能。

### 显卡与编解码器

Queqiao 默认选择两端都支持的视频格式，也可在会话控制中心手动指定。可用格式取决于显卡型号和驱动。

| 平台 | 显卡厂商 | 编码（被控端） | 解码（主控端） |
|---|---|---|---|
| **Windows** | NVIDIA | NVENC（H.264、H.265、AV1） | NVDEC（H.264、H.265） |
| **Windows** | Intel | Quick Sync / oneVPL（H.264、H.265） | oneVPL（H.264、H.265） |
| **Windows** | AMD | AMF（H.264、H.265） | AMF（H.264、H.265） |
| **Windows** | 各厂商通用 | Media Foundation（H.264、H.265、AV1） | Media Foundation（H.264、H.265、AV1） |
| **Linux** | NVIDIA | NVENC（H.264、H.265、AV1） | NVDEC（H.264、H.265、AV1） |
| **Linux** | Intel、AMD 及其他 | OpenH264（H.264，软件） | OpenH264（H.264，软件） |
| **macOS** | Apple 芯片和 Intel | VideoToolbox（H.264、H.265） | VideoToolbox（H.264、H.265） |

Windows 上，AV1 解码统一使用 Media Foundation。各桌面平台都可以用 OpenH264 在 CPU 上编解码 H.264。

Android 和 iOS/iPadOS 主控端分别使用系统的 MediaCodec 和 VideoToolbox 解码。

#### 色彩

| 会话编码 | 色度采样与色深 |
|---|---|
| H.264 | 4:2:0，8 位 |
| H.265（NVIDIA NVENC/NVDEC、Intel oneVPL） | 4:2:0 或 4:4:4，均支持 8 位或 10 位 |
| H.265（AMD AMF） | 4:2:0，8 位或 10 位 |
| H.265（Windows Media Foundation） | 4:2:0，8 位 |
| AV1 | 4:2:0，8 位 |

桌面视频采用 BT.709 有限范围。两端都支持时，可在会话控制中心开启 H.265 的 4:4:4，保留彩色小字和细线的边缘细节。

### 网络

在大多数家庭和办公网络中，设备可通过 IPv4 或 IPv6 直连。如果网络条件限制直连（例如使用手机热点时），会话会通过你的服务器中转。连接服务器时，Queqiao 会绕过本机代理和 VPN 网卡。

---

## 问题与反馈

- 如有疑问、遇到故障或有改进建议，欢迎[提交 Issue](https://github.com/GuoWQ222/Queqiao/issues)。报告故障时，请附上操作步骤、实际结果、操作系统和 Queqiao 版本（运行 `queqiao-agent --version` 查看）。
- 关注[鹊桥 Telegram 频道](https://t.me/Queqiaolink)获取项目动态，或加入 [Telegram 交流群（Queqiao Chat）](https://t.me/+EmCu4csdMnZiYmQ1)提问、分享使用经验。
- 在 QQ 中搜索群名 **鹊桥交流群** 即可找到 QQ 群。

---

## 许可

© 2026 GuoWQ222。**版权所有，侵权必究。**

你可以下载、安装并运行 Queqiao 供自己使用。未经著作权人事先书面许可，禁止二次分发或商业销售 Queqiao 的全部或部分内容，包括免费分发、提供下载镜像，以及单独或捆绑销售。原版和修改版均适用。详见[许可文件](LICENSE)。

第三方组件各自遵循原有许可证，包括打过补丁的 sctp-proto、从 NVIDIA、Intel 和 AMD 以 MIT 许可证发布的头文件生成的绑定，以及编译进程序的 Rust 依赖。详见[第三方声明](THIRD_PARTY_NOTICES.md)。
