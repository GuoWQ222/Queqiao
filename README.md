<p align="center"><img src="docs/images/logo.png" width="92" alt="Queqiao · 鹊桥"></p>
<h1 align="center">Queqiao · 鹊桥</h1>
<p align="center"><a href="README.zh-CN.md">简体中文</a> &nbsp; · &nbsp; <b>English</b></p>
<p align="center"><strong>Control your computers from a desktop, phone or tablet.</strong></p>
<p align="center"><a href="https://github.com/GuoWQ222/Queqiao/releases/latest">Latest release</a> &nbsp; · &nbsp; <a href="update/README.md">Verify</a> &nbsp; · &nbsp; <a href="https://github.com/GuoWQ222/Queqiao/issues/new/choose">Feedback</a> &nbsp; · &nbsp; <a href="community/README.md">Layouts</a></p>

## Download Queqiao 0.4.0

| Platform | Download | Requirements |
| --- | --- | --- |
| **Windows** | [EXE · 48.3 MiB](https://github.com/GuoWQ222/Queqiao/releases/download/v0.4.0/queqiao-setup-0.4.0.exe) | Windows 10 1809+ / 11 · x64 |
| **macOS** | [PKG · 42.4 MiB](https://github.com/GuoWQ222/Queqiao/releases/download/v0.4.0/Queqiao-0.4.0.pkg) | macOS 11+ · Apple Silicon / Intel |
| **Linux · DEB** | [DEB · 24.9 MiB](https://github.com/GuoWQ222/Queqiao/releases/download/v0.4.0/queqiao_0.4.0_amd64.deb) | Ubuntu 20.04+ / Debian 11+ · amd64 |
| **Linux · RPM** | [RPM · 34.3 MiB](https://github.com/GuoWQ222/Queqiao/releases/download/v0.4.0/queqiao-0.4.0-1.x86_64.rpm) | x86_64 · glibc ≥ 2.35 · libwlroots.so.10 |
| **Android** | [APK · 79.8 MiB](https://github.com/GuoWQ222/Queqiao/releases/download/v0.4.0/queqiao-0.4.0.apk) | Android 8+ · arm64-v8a / armeabi-v7a / x86_64 |
| **iPhone / iPad** | [IPA · 30.0 MiB](https://github.com/GuoWQ222/Queqiao/releases/download/v0.4.0/Queqiao-0.4.0.ipa) | iOS / iPadOS 15+ |

[Mirror · 清华云盘](https://cloud.tsinghua.edu.cn/d/08a0afc06f5b4a21a71a/) · [iPhone and iPad installation guide](https://github.com/GuoWQ222/Queqiao/releases/download/v0.4.0/Queqiao-iPhone-Installation-Guide.pdf) · [All versions](releases/README.md) · [SHA-256](releases/v0.4.0/SHA256SUMS.txt)

Choose an installer above or in [Releases](https://github.com/GuoWQ222/Queqiao/releases/latest). GitHub’s **Source code** archives contain public tools, documentation and supporting files. The full client and server are developed separately.

**First connection.** Install Queqiao on the computer you want to control and sign in. Sign in with the same account on another computer, phone or tablet, choose an online computer, and select **Connect**. Mobile devices act as controllers.

**Updating.** Check for updates in the Windows, macOS, Linux or Android app. For multi-display sessions, upgrade both ends to 0.4.0.

**Before installing.** Windows programs and the Mac app use project self-signed certificates. The outer PKG is unsigned and has no Apple notarization. The IPA requires your own signature for sideloading. [Verify the downloaded files offline](update/README.md).

## Using 0.4.0

| Task | How |
| --- | --- |
| Drag a file on mobile | Hold one finger for about 300 ms, then drag. Tap with two fingers for a right click, slide to scroll or pinch to zoom. |
| Choose mouse behavior | Select automatic, follow cursor, always turn or desktop mode. Keep separate choices for each PC and layout. |
| Work on multiple displays | Drag a screen tab into its own window. Each window controls its own Super Screen setting. Queqiao remembers scaling and the switch per display. |
| Send shortcuts | Add combinations in Keyboard → Shortcuts, or try the [presentation and reading layouts](community/README.md). |
| Invite someone to help | Set, change or disable a fixed code. Start an invitation each time. Keep the code out of public reports. |

This release also improves direct connections, recovery on unstable networks and AMD encoding, with fixes for portrait capture and desktop restoration. [Read the release notes](https://github.com/GuoWQ222/Queqiao/releases/tag/v0.4.0).

![Queqiao device list and connection window](docs/images/main-window.png)

## Feedback and community

[Report a problem](https://github.com/GuoWQ222/Queqiao/issues/new?template=bug.yml) · [Suggest a feature](https://github.com/GuoWQ222/Queqiao/issues/new?template=idea.yml) · [Share a layout](https://github.com/GuoWQ222/Queqiao/issues/new?template=layout.yml) · [Browse issues](https://github.com/GuoWQ222/Queqiao/issues)

Include both operating systems, app versions and steps to reproduce. Redact account details, device IDs, codes, IP addresses and private screen content. Join beta testing via [QQ](docs/images/qq-beta-group.png) or [Xiaohongshu](docs/images/xiaohongshu-beta-group.jpg).

## License and companion source

[License](LICENSE) · [Third-party notices](THIRD_PARTY_NOTICES.md) · [Windows privacy video component source](https://cloud.tsinghua.edu.cn/d/08a0afc06f5b4a21a71a/files/?dl=1&p=/Queqiao-privacy-video-source.zip) · [Build instructions](third_party/privacy-video/FFmpeg-SOURCE.txt)

© 2026 GuoWQ222. All rights reserved. Third-party components retain their own licenses.
