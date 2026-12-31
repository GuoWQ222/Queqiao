# 验证下载 · Verify a download

从 [Releases](https://github.com/GuoWQ222/Queqiao/releases/latest) 下载安装包，保留 GitHub 附件原名。下载并解压[公开工具包](https://github.com/GuoWQ222/Queqiao/archive/refs/heads/main.zip)，进入包含 `tools` 的目录。需要 Node.js 22 或更高版本，无需安装 npm 依赖。

Download an installer from Releases and keep its original name. Extract the [public tools](https://github.com/GuoWQ222/Queqiao/archive/refs/heads/main.zip) and run these commands from the folder containing `tools`. Use Node.js 22 or later. No npm install is needed.

~~~sh
node tools/verify.mjs --manifests
node tools/verify.mjs "queqiao-setup-0.5.1.exe"
node tools/verify.mjs "/path/to/queqiao-0.5.1.apk"
~~~

将示例文件名换成实际路径。第一条命令只验证清单。传入文件路径才会读取安装包。工具离线运行，不执行安装包。校验失败时退出码为 1，请先核对文件名、版本和来源。

Replace the example path with your download. The first command checks only the manifests. Pass a file path to check its contents. The verifier runs offline and never launches the file. Exit code 1 indicates failure. Check the name, version and origin before proceeding.

| 文件 · File | 校验依据 · Evidence |
| --- | --- |
| Windows EXE | [JSON](queqiao-update.json) · [Ed25519](queqiao-update.json.sig) |
| macOS PKG | [JSON](queqiao-update-pkg.json) · [Ed25519](queqiao-update-pkg.json.sig) |
| Linux DEB x86_64 | [JSON](queqiao-update-deb.json) · [Ed25519](queqiao-update-deb.json.sig) |
| Linux DEB ARM64 | [JSON](queqiao-update-deb-arm64.json) · [Ed25519](queqiao-update-deb-arm64.json.sig) |
| Linux RPM | [JSON](queqiao-update-rpm.json) · [Ed25519](queqiao-update-rpm.json.sig) |
| Android APK | [JSON](queqiao-update-apk.json) · [Ed25519](queqiao-update-apk.json.sig) |
| iOS IPA / PDF / Queqiao-privacy-video-source.zip | [仅 SHA-256 · checksum only](../releases/v0.5.1/SHA256SUMS.txt) |

前六项先验证原始 JSON 字节的 Ed25519 签名，再核对安装包名称、大小与 SHA-256。签名验证不代表系统公证，也不检查是否有更新版本。历史版本的附件哈希见[版本索引](../releases/README.md)。

The first six checks verify the exact JSON bytes with Ed25519, then match the file name, size and SHA-256. This does not check platform notarization or whether a newer release exists. See the [archive](../releases/README.md) for older file hashes.

**发布公钥 · Release public key**

`816a700b5eb3be714124368e8748ad214749628f330d43b2e64ad6130b98f0aa`

若要独立验证，请与此前从可信渠道保存的公钥核对。

For independent verification, compare this key with one previously obtained through a trusted channel.

旧版桌面客户端仍读取 `main/update/`。请保留文件名、原始换行与配套签名。Android 客户端继续读取云盘清单，此处提供同一份文件供离线核对。

Older desktops still read `main/update/`. Preserve file names, exact bytes and detached signatures. Android continues to use the cloud feed. The same files are provided here for offline checks.
