<p align="center"><img src="docs/images/logo.png" width="92" alt="鹊桥"></p>
<h1 align="center">鹊桥</h1>
<p align="center"><b>简体中文</b> &nbsp; · &nbsp; <a href="README.md">English</a></p>
<p align="center"><strong>用电脑、手机或平板，远程控制自己的电脑。</strong></p>
<p align="center"><a href="https://github.com/GuoWQ222/Queqiao/releases/latest">下载最新版</a> &nbsp; · &nbsp; <a href="update/README.md">验证下载</a> &nbsp; · &nbsp; <a href="https://github.com/GuoWQ222/Queqiao/issues/new/choose">提交反馈</a> &nbsp; · &nbsp; <a href="community/README.md">社区键位</a></p>

## 下载鹊桥 0.4.0

| 平台 | 下载 | 系统要求 |
| --- | --- | --- |
| **Windows** | [EXE · 48.3 MiB](https://github.com/GuoWQ222/Queqiao/releases/download/v0.4.0/queqiao-setup-0.4.0.exe) | Windows 10 1809+ / 11 · x64 |
| **macOS** | [PKG · 42.4 MiB](https://github.com/GuoWQ222/Queqiao/releases/download/v0.4.0/Queqiao-0.4.0.pkg) | macOS 11+ · Apple Silicon / Intel |
| **Linux · DEB** | [DEB · 24.9 MiB](https://github.com/GuoWQ222/Queqiao/releases/download/v0.4.0/queqiao_0.4.0_amd64.deb) | Ubuntu 20.04+ / Debian 11+ · amd64 |
| **Linux · RPM** | [RPM · 34.3 MiB](https://github.com/GuoWQ222/Queqiao/releases/download/v0.4.0/queqiao-0.4.0-1.x86_64.rpm) | x86_64 · glibc ≥ 2.35 · libwlroots.so.10 |
| **Android** | [APK · 79.8 MiB](https://github.com/GuoWQ222/Queqiao/releases/download/v0.4.0/queqiao-0.4.0.apk) | Android 8+ · arm64-v8a / armeabi-v7a / x86_64 |
| **iPhone / iPad** | [IPA · 30.0 MiB](https://github.com/GuoWQ222/Queqiao/releases/download/v0.4.0/Queqiao-0.4.0.ipa) | iOS / iPadOS 15+ |

[清华云盘备用下载](https://cloud.tsinghua.edu.cn/d/08a0afc06f5b4a21a71a/) · [iPhone 和 iPad 安装教程](https://github.com/GuoWQ222/Queqiao/releases/download/v0.4.0/Queqiao-iPhone-Installation-Guide.pdf) · [历史版本](releases/README.md) · [SHA-256](releases/v0.4.0/SHA256SUMS.txt)

请从上表或 [Releases](https://github.com/GuoWQ222/Queqiao/releases/latest) 选择安装包。GitHub 自动生成的 **Source code** 压缩包只包含公开工具、文档和配套文件。完整客户端和服务端在独立仓库开发。

- **首次使用**　在需要被远控的电脑上安装鹊桥并登录。再在另一台电脑、手机或平板登录同一账号，选中在线设备，点击「连接」。手机和平板用作主控端。
- **升级**　Windows、macOS、Linux 和 Android 可在应用内检查更新。多屏使用时建议两端都升级到 0.4.0。
- **安装提示**　Windows 程序和 Mac 应用使用项目自签名证书。PKG 外层未签名且未经 Apple 公证。IPA 需自行签名安装。安装前可用[离线工具](update/README.md)核对下载文件。

## 0.4.0 使用提示

| 想做什么 | 操作 |
| --- | --- |
| 手机上拖动文件 | 单指长按约 300 毫秒后拖动。双指轻点可点击右键，双指滑动可滚动，捏合可缩放。 |
| 调整鼠标或转向 | 手机智能鼠标可选自动、随光标、始终转向或桌面。多台电脑和不同键位方案可分别设置。 |
| 独立控制多个显示器 | 将屏幕标签拖到单独窗口。每个窗口只切换对应屏幕的超级屏幕，重连时按屏恢复开关和缩放。 |
| 快速发送组合键 | 打开「键盘 → 快捷键」，添加常用组合键。也可以试试[演示翻页和文档阅读键位](community/README.md)。 |
| 再次邀请远程帮助 | 可设置、更换或关闭固定验证码。每次仍需要主动发起邀请，切勿在公开 Issue 中贴出验证码。 |

本版还改进了弱网恢复、P2P 直连和 AMD 显卡编码，修复了多屏切换、竖屏采集和断开后桌面恢复等问题。[查看发布说明](https://github.com/GuoWQ222/Queqiao/releases/tag/v0.4.0)

![鹊桥设备列表与连接窗口](docs/images/main-window-zh-CN.png)

## 反馈与社区

[报告问题](https://github.com/GuoWQ222/Queqiao/issues/new?template=bug.yml) · [提出建议](https://github.com/GuoWQ222/Queqiao/issues/new?template=idea.yml) · [分享原创键位](https://github.com/GuoWQ222/Queqiao/issues/new?template=layout.yml) · [浏览已有讨论](https://github.com/GuoWQ222/Queqiao/issues)

反馈时请注明两端系统、鹊桥版本和复现步骤。请遮住账号、设备标识、验证码、IP 地址和私人画面。想试用新版本，可查看 [QQ 内测群](docs/images/qq-beta-group.png)或[小红书内测群](docs/images/xiaohongshu-beta-group.jpg)。

## 许可与配套源码

[许可](LICENSE) · [第三方声明](THIRD_PARTY_NOTICES.md) · [Windows 隐私视频组件源码包](https://cloud.tsinghua.edu.cn/d/08a0afc06f5b4a21a71a/files/?dl=1&p=/Queqiao-privacy-video-source.zip) · [构建说明](third_party/privacy-video/FFmpeg-SOURCE.txt)

© 2026 GuoWQ222。保留所有权利。第三方组件按各自的许可使用。
