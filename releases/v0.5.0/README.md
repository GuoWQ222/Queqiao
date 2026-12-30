**鹊桥 0.5.0 重新设计了电脑和手机端的界面，新增设备壁纸预览和 Linux ARM64 安装包。**

## 内测体验

想提前试用新版本，可以扫码加入[小红书内测群](https://github.com/GuoWQ222/Queqiao/blob/main/docs/images/xiaohongshu-beta-group.jpg)或 [QQ 内测群](https://github.com/GuoWQ222/Queqiao/blob/main/docs/images/qq-beta-group.png)。

## 下载

| 平台 | 安装包 |
| --- | --- |
| Android 8.0 及以上 · arm64-v8a / armeabi-v7a / x86_64 | [queqiao-0.5.0.apk](https://github.com/GuoWQ222/Queqiao/releases/download/v0.5.0/queqiao-0.5.0.apk) |
| 鸿蒙 HarmonyOS（支持安装安卓 APK 的版本） | [queqiao-0.5.0.apk](https://github.com/GuoWQ222/Queqiao/releases/download/v0.5.0/queqiao-0.5.0.apk) |
| Windows 10 1809 及以上 / Windows 11 · x64 | [queqiao-setup-0.5.0.exe](https://github.com/GuoWQ222/Queqiao/releases/download/v0.5.0/queqiao-setup-0.5.0.exe) |
| macOS 11 及以上 · Apple 芯片与 Intel 通用 | [Queqiao-0.5.0.pkg](https://github.com/GuoWQ222/Queqiao/releases/download/v0.5.0/Queqiao-0.5.0.pkg) |
| iOS / iPadOS 15 及以上 | [Queqiao-0.5.0.ipa](https://github.com/GuoWQ222/Queqiao/releases/download/v0.5.0/Queqiao-0.5.0.ipa) |
| Ubuntu 20.04 / 22.04 / 24.04 / 26.04、Debian 11 / 12 / 13 · amd64 | [queqiao_0.5.0_amd64.deb](https://github.com/GuoWQ222/Queqiao/releases/download/v0.5.0/queqiao_0.5.0_amd64.deb) |
| Ubuntu 22.04 / 24.04 等使用 glibc 2.35 及以上的 ARM64 系统 | [queqiao_0.5.0_arm64.deb](https://github.com/GuoWQ222/Queqiao/releases/download/v0.5.0/queqiao_0.5.0_arm64.deb) |
| Linux · RPM 发行版 · x86_64（需 glibc 2.35 及以上和 libwlroots.so.10） | [queqiao-0.5.0-1.x86_64.rpm](https://github.com/GuoWQ222/Queqiao/releases/download/v0.5.0/queqiao-0.5.0-1.x86_64.rpm) |

Windows、macOS、Linux 和 Android 用户也可以在鹊桥里点击「检查更新」。iPhone 和 iPad 用户下载 IPA 后，需自行签名并侧载安装。详见[鹊桥-iPhone/iPad安装教程（PDF）](https://github.com/GuoWQ222/Queqiao/releases/download/v0.5.0/Queqiao-iPhone-iPad-Installation-Guide.pdf)。

## 更新内容

- 桌面端重新设计了设备列表、登录页和账号页面，新增浅紫、浅粉、浅绿、浅蓝和浅橙五种主题。
- 手机端的设备卡片可以显示电脑壁纸。点按壁纸即可连接电脑，点按右侧信息可查看设备详情。
- 电脑离线后，已缓存的壁纸会变为灰色。点按灰色壁纸可尝试远程开机，需要电脑支持网络唤醒，且同一局域网内有在线的辅助设备。
- 改进手机端的页面导航和终端输入，修复账号失效后桌面端仍显示旧设备列表的问题。
- 改进超级屏幕长时间连接中断后的自动重连，新增适用于 Linux ARM64 的 DEB 安装包。

建议先结束远程会话，更新被控电脑及系统服务，再更新手机或其他主控设备。

## 安装说明

Windows 使用项目自签名测试证书。macOS 应用和虚拟麦克风驱动使用项目自签名证书，PKG 外层未签名，未经 Apple 公证。Android 沿用原发布签名链。本次 Android 和 iOS 构建号均为 508。

[核对下载文件的 SHA-256](https://github.com/GuoWQ222/Queqiao/blob/main/releases/v0.5.0/SHA256SUMS.txt) · [Windows 隐私屏组件源码和许可](https://github.com/GuoWQ222/Queqiao/releases/download/v0.5.0/Queqiao-privacy-video-source.zip)

版权所有 © 2026 GuoWQ222。保留所有权利。
