**鹊桥 0.4.2 修复了手机打开超级屏幕失败、接管后画面卡在 0 FPS 和中转节点数据不刷新等问题。**

## 内测体验

想提前试用新版本，可以扫码加入[小红书内测群](https://github.com/GuoWQ222/Queqiao/blob/main/docs/images/xiaohongshu-beta-group.jpg)或 [QQ 内测群](https://github.com/GuoWQ222/Queqiao/blob/main/docs/images/qq-beta-group.png)。

## 下载

| 平台 | 安装包 |
| --- | --- |
| Android 8.0 及以上 · arm64-v8a / armeabi-v7a / x86_64 | [queqiao-0.4.2.apk](https://github.com/GuoWQ222/Queqiao/releases/download/v0.4.2/queqiao-0.4.2.apk) |
| 鸿蒙 HarmonyOS（支持安装安卓 APK 的版本） | [queqiao-0.4.2.apk](https://github.com/GuoWQ222/Queqiao/releases/download/v0.4.2/queqiao-0.4.2.apk) |
| Windows 10 1809 及以上 / Windows 11 · x64 | [queqiao-setup-0.4.2.exe](https://github.com/GuoWQ222/Queqiao/releases/download/v0.4.2/queqiao-setup-0.4.2.exe) |
| macOS 11 及以上 · Apple 芯片与 Intel 通用 | [Queqiao-0.4.2.pkg](https://github.com/GuoWQ222/Queqiao/releases/download/v0.4.2/Queqiao-0.4.2.pkg) |
| iOS / iPadOS 15 及以上 | [Queqiao-0.4.2.ipa](https://github.com/GuoWQ222/Queqiao/releases/download/v0.4.2/Queqiao-0.4.2.ipa) |
| Ubuntu 20.04 / 22.04 / 24.04 / 26.04、Debian 11 / 12 / 13 · amd64 | [queqiao_0.4.2_amd64.deb](https://github.com/GuoWQ222/Queqiao/releases/download/v0.4.2/queqiao_0.4.2_amd64.deb) |
| Linux · RPM 发行版 · x86_64（需 glibc 2.35 及以上和 libwlroots.so.10） | [queqiao-0.4.2-1.x86_64.rpm](https://github.com/GuoWQ222/Queqiao/releases/download/v0.4.2/queqiao-0.4.2-1.x86_64.rpm) |

Windows、macOS、Linux 和 Android 用户也可以在鹊桥里点击「检查更新」。iPhone 和 iPad 用户下载 IPA 后，需自行签名并侧载安装。详见[iPhone 安装教程（PDF）](https://github.com/GuoWQ222/Queqiao/releases/download/v0.4.2/Queqiao-iPhone-Installation-Guide.pdf)。

## 更新内容

- 修复部分手机在多屏环境下无法打开超级屏幕的问题。
- 其他设备接管远控后，原手机端会退出该会话，避免画面停留在 0 FPS。
- 修复手机端中转服务器列表长时间不显示延迟和占用率的问题。张家口节点归入华北。
- 改进接管连接的超时重试，修复部分 Windows 虚拟机无法读取刷新率时画面被限制为每秒 1 帧的问题。

建议先结束远程会话，更新被控电脑及系统服务，再更新手机或其他主控设备。

## 安装说明

Windows 使用项目自签名测试证书。macOS 应用和虚拟麦克风驱动使用项目自签名证书，PKG 外层未签名，未经 Apple 公证。Android 沿用原发布签名链。本次 Android 和 iOS 构建号均为 410。

[核对下载文件的 SHA-256](https://github.com/GuoWQ222/Queqiao/blob/main/releases/v0.4.2/SHA256SUMS.txt) · [Windows 隐私屏组件源码和许可](https://github.com/GuoWQ222/Queqiao/releases/download/v0.4.2/Queqiao-privacy-video-source.zip)

版权所有 © 2026 GuoWQ222。保留所有权利。
