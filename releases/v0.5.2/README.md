**鹊桥 0.5.2 支持自选 Windows 安装目录，优化远控文字显示和 Intel 核显编码，并修复平板顶部触控问题。**

## 内测体验

想提前试用新版本，可以扫码加入[小红书内测群](https://github.com/GuoWQ222/Queqiao/blob/main/docs/images/xiaohongshu-beta-group.jpg)或 [QQ 内测群](https://github.com/GuoWQ222/Queqiao/blob/main/docs/images/qq-beta-group.png)。

## 下载

也可以从[清华大学云盘](https://cloud.tsinghua.edu.cn/d/c9e7b92bb1ed4c519622/)下载安装包和校验文件。

| 平台 | 安装包 |
| --- | --- |
| Android 8.0 及以上 · arm64-v8a / armeabi-v7a / x86_64 | [queqiao-0.5.2.apk](https://github.com/GuoWQ222/Queqiao/releases/download/v0.5.2/queqiao-0.5.2.apk) |
| 鸿蒙 HarmonyOS（支持安装安卓 APK 的版本） | [queqiao-0.5.2.apk](https://github.com/GuoWQ222/Queqiao/releases/download/v0.5.2/queqiao-0.5.2.apk) |
| Windows 10 1809 及以上 / Windows 11 · x64 | [queqiao-setup-0.5.2.exe](https://github.com/GuoWQ222/Queqiao/releases/download/v0.5.2/queqiao-setup-0.5.2.exe) |
| macOS 11 及以上 · Apple 芯片与 Intel 通用 | [Queqiao-0.5.2.pkg](https://github.com/GuoWQ222/Queqiao/releases/download/v0.5.2/Queqiao-0.5.2.pkg) |
| iOS / iPadOS 15 及以上 | [Queqiao-0.5.2.ipa](https://github.com/GuoWQ222/Queqiao/releases/download/v0.5.2/Queqiao-0.5.2.ipa) |
| Ubuntu 20.04 / 22.04 / 24.04 / 26.04、Debian 11 / 12 / 13 · amd64 | [queqiao_0.5.2_amd64.deb](https://github.com/GuoWQ222/Queqiao/releases/download/v0.5.2/queqiao_0.5.2_amd64.deb) |
| Ubuntu 22.04 / 24.04 等使用 glibc 2.35 及以上的 ARM64 系统 | [queqiao_0.5.2_arm64.deb](https://github.com/GuoWQ222/Queqiao/releases/download/v0.5.2/queqiao_0.5.2_arm64.deb) |
| Linux · RPM 发行版 · x86_64（需 glibc 2.35 及以上和 libwlroots.so.10） | [queqiao-0.5.2-1.x86_64.rpm](https://github.com/GuoWQ222/Queqiao/releases/download/v0.5.2/queqiao-0.5.2-1.x86_64.rpm) |

Windows、macOS、Linux 和 Android 用户也可以在鹊桥里点击「检查更新」。iPhone 和 iPad 用户下载 IPA 后，需自行签名并侧载安装。详见[鹊桥-iPhone/iPad安装教程（PDF）](https://github.com/GuoWQ222/Queqiao/releases/download/v0.5.2/Queqiao-iPhone-iPad-Installation-Guide.pdf)。

## 更新内容

- Windows 安装时可以选择安装目录，也可以一键恢复推荐位置。
- 优化 Windows 远控的文字清晰度和 Intel 核显编码，减少暂停远控时的桌面采集开销。
- 修复 iPad 和 Android 平板部分窗口顶部点按无响应的问题。
- 改进手机端协助邀请的粘贴和收藏删除操作。
- 新用户默认使用雾白主题，已选择的主题保留不变。

建议先结束远程会话，更新被控电脑及系统服务，再更新手机或其他主控设备。

## 安装说明

Windows 使用项目自签名测试证书。macOS 应用和虚拟麦克风驱动使用项目自签名证书，PKG 外层未签名，未经 Apple 公证。Android 沿用原发布签名链。本次 Android 和 iOS 构建号均为 510。

[核对下载文件的 SHA-256](https://github.com/GuoWQ222/Queqiao/blob/main/releases/v0.5.2/SHA256SUMS.txt) · [Windows 隐私屏组件源码和许可](https://github.com/GuoWQ222/Queqiao/releases/download/v0.5.2/Queqiao-privacy-video-source.zip)

版权所有 © 2027 GuoWQ222。保留所有权利。
