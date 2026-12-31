**鹊桥 0.5.1 支持在电脑上更改账户名，新增雾白、石墨灰和黑金主题。**

## 内测体验

想提前试用新版本，可以扫码加入[小红书内测群](https://github.com/GuoWQ222/Queqiao/blob/main/docs/images/xiaohongshu-beta-group.jpg)或 [QQ 内测群](https://github.com/GuoWQ222/Queqiao/blob/main/docs/images/qq-beta-group.png)。

## 下载

也可以从[清华大学云盘](https://cloud.tsinghua.edu.cn/d/f4f230fd13d14c04be2e/)下载安装包和校验文件。

| 平台 | 安装包 |
| --- | --- |
| Android 8.0 及以上 · arm64-v8a / armeabi-v7a / x86_64 | [queqiao-0.5.1.apk](https://github.com/GuoWQ222/Queqiao/releases/download/v0.5.1/queqiao-0.5.1.apk) |
| 鸿蒙 HarmonyOS（支持安装安卓 APK 的版本） | [queqiao-0.5.1.apk](https://github.com/GuoWQ222/Queqiao/releases/download/v0.5.1/queqiao-0.5.1.apk) |
| Windows 10 1809 及以上 / Windows 11 · x64 | [queqiao-setup-0.5.1.exe](https://github.com/GuoWQ222/Queqiao/releases/download/v0.5.1/queqiao-setup-0.5.1.exe) |
| macOS 11 及以上 · Apple 芯片与 Intel 通用 | [Queqiao-0.5.1.pkg](https://github.com/GuoWQ222/Queqiao/releases/download/v0.5.1/Queqiao-0.5.1.pkg) |
| iOS / iPadOS 15 及以上 | [Queqiao-0.5.1.ipa](https://github.com/GuoWQ222/Queqiao/releases/download/v0.5.1/Queqiao-0.5.1.ipa) |
| Ubuntu 20.04 / 22.04 / 24.04 / 26.04、Debian 11 / 12 / 13 · amd64 | [queqiao_0.5.1_amd64.deb](https://github.com/GuoWQ222/Queqiao/releases/download/v0.5.1/queqiao_0.5.1_amd64.deb) |
| Ubuntu 22.04 / 24.04 等使用 glibc 2.35 及以上的 ARM64 系统 | [queqiao_0.5.1_arm64.deb](https://github.com/GuoWQ222/Queqiao/releases/download/v0.5.1/queqiao_0.5.1_arm64.deb) |
| Linux · RPM 发行版 · x86_64（需 glibc 2.35 及以上和 libwlroots.so.10） | [queqiao-0.5.1-1.x86_64.rpm](https://github.com/GuoWQ222/Queqiao/releases/download/v0.5.1/queqiao-0.5.1-1.x86_64.rpm) |

Windows、macOS、Linux 和 Android 用户也可以在鹊桥里点击「检查更新」。iPhone 和 iPad 用户下载 IPA 后，需自行签名并侧载安装。详见[鹊桥-iPhone/iPad安装教程（PDF）](https://github.com/GuoWQ222/Queqiao/releases/download/v0.5.1/Queqiao-iPhone-iPad-Installation-Guide.pdf)。

## 更新内容

- 在电脑端的「设置 → 账号」中可以更改账户名。改名后，已绑定的邮箱、设备和登录状态都会保留。
- 电脑和手机新增雾白、石墨灰和黑金主题。远控菜单、虚拟键盘和文件传输界面会跟随主题配色。
- 优化电脑重命名和账户名编辑窗口，修复更改账户名时意外切换到粉色主题的问题。
- 修复 Windows 调整窗口大小后设备列表错位，以及 macOS 和 Linux 登录页显示不完整的问题。
- 修复 X11 确认弹窗的黑色边角和 iOS 手势引导动画静止的问题。

建议先结束远程会话，更新被控电脑及系统服务，再更新手机或其他主控设备。

## 安装说明

Windows 使用项目自签名测试证书。macOS 应用和虚拟麦克风驱动使用项目自签名证书，PKG 外层未签名，未经 Apple 公证。Android 沿用原发布签名链。本次 Android 和 iOS 构建号均为 509。

[核对下载文件的 SHA-256](https://github.com/GuoWQ222/Queqiao/blob/main/releases/v0.5.1/SHA256SUMS.txt) · [Windows 隐私屏组件源码和许可](https://github.com/GuoWQ222/Queqiao/releases/download/v0.5.1/Queqiao-privacy-video-source.zip)

版权所有 © 2026 GuoWQ222。保留所有权利。
