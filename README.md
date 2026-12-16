# Modleaf

[![macOS](https://github.com/Sigurd-git/Modleaf/actions/workflows/ci.yml/badge.svg)](https://github.com/Sigurd-git/Modleaf/actions/workflows/ci.yml)

**为 Mac 上的应用开发和使用插件。** 在「插件中心」按应用管理功能，在「开发工具」创建自己的 Rust 插件。宿主独立运行，不修改目标应用的程序包、签名或更新流程。

Modleaf is a Rust plugin host for macOS. Build a local tool, install it for a specific app, and run it from the desktop or CLI. The first built-in capability is archival and verified retrieval.

## 从哪里开始

- **想用现成的插件**　打开「插件中心」，点应用旁的「管理」。内置插件可以逐个停用。开启插件并不会自动备份。
- **想写自己的插件**　在「开发工具」生成 Rust 工程，或在「插件中心 → 本地插件」预览并安装随包提供的 [Text Tools](examples/text-utils)。示例能对手动输入的文字按行去重、合并空行，无需配置网盘。见 [插件开发指南](docs/PLUGINS.md)。
- **想备份或找回文件**　在「存储位置」添加文件夹或网盘，按[备份与取回指南](docs/ARCHIVE.md)配置各个应用。

已在用早期版本的 Mac，请先看[已有归档的注意事项](docs/ARCHIVE.md#已有归档的-mac)。0.4 调整了目录和设置格式。

### 第一次备份

1. 在「存储位置」选择独立的本地文件夹或连接服务器。点击「测试连接」检查地址和访问权限。登录专用密码可选「仅本次使用」，退出后清除。
2. 在「备份计划」勾选应用、文件类型和时间范围。点「仅扫描」核对数量和大小，再保存计划并点「备份一次」。原件会留在本机。
3. 到「归档文件」搜索文件。选中后按空格预览，点「核对归档」校验内容，或用「另存为…」导出副本。

用 ⌘1 到 ⌘7 按侧栏顺序切换页面，⌘R 刷新。在归档页按 ⌘F 搜索，按回车进入结果，用方向键选择，按空格或双击预览，按 Esc 退出预览。连接失败时点提示里的处理按钮，或回到「存储位置」查看上次检查结果。

## 内置插件

| 应用 | 可以处理的内容 | 取回和本机空间 |
| --- | --- | --- |
| [微信](plugins/wechat) | 聊天文件、图片、原视频 | 手动取回、校验后释放、所有聊天的原卡片取回 |
| [WhatsApp](plugins/whatsapp) | 文档、照片、音频、视频 | 手动取回、校验后释放、可选外接盘副本 |
| [Codex](plugins/codex) | 会话、已归档会话、生成图片，含 Zstandard 压缩记录 | 预览和恢复，保留原件 |
| [Claude Code](plugins/claude-code) | 会话、工具结果、子任务、文件历史 | 预览和恢复，保留原件 |
| [Outlook](plugins/outlook) | 指定目录里已经导出的附件 | 保留原件，不读取邮箱数据库 |

**所有聊天共用一个取回开关，默认关闭。** 在「微信取回」检查存储位置和辅助功能权限，打开「所有聊天自动取回」。开启「备份后自动关联」后，正常备份即可，不用事先翻看聊天。保留原件，让微信主窗口处于前台，电脑空闲时 Modleaf 会通过微信的「搜索聊天记录」和访达核对原消息。窗口可能短暂出现，键鼠操作会中断核对。也可以点「补关联已有归档」，一次检查所有位置中仍有本机原件的微信文档。核对来源不下载文件。

**自动取回与预览**　ZIP、RAR、GZ、DMG 和 DOC 在来源核实后也能从微信原卡片自动取回。Modleaf 校验文件后将其放回原位，使用系统预览，不自动解压、挂载或运行宏。

**历史匹配**　如果这台 Mac 已保存单独核对过的历史匹配记录，可在「微信取回」点「历史匹配」查看。应用只读取这类记录，安装或同步归档清单不会生成记录。详见[历史匹配的条件与限制](docs/ARCHIVE.md#历史匹配)。

点开缺失文件后，Modleaf 会核对聊天标题、卡片显示的分钟、文件名、大小和本机备份记录。**微信界面没有稳定的消息编号。** 同名聊天、未被观察到的重名附件或下载时间恰好对应另一条同名消息，仍可能导致误配。已知冲突和缺少证据的文件可从「归档文件」手动取回。当前适配腾讯签名的 Mac 微信 4.2.0（270416）简体中文主聊天页。详见[微信取回设置与限制](docs/ARCHIVE.md#在微信点开原卡片)。

## 在 Mac 上构建

桌面包面向 Apple 芯片和 macOS 14 及以上系统。安装 Xcode 命令行工具和 Rust 1.95 后，在仓库根目录运行以下命令。打包工具拒绝覆盖已有的应用包，再次打包时请选新的输出路径。

```sh
export MACOSX_DEPLOYMENT_TARGET=14.0
cargo build --release --locked -p modleaf -p modleaf-package -p text-utils
target/release/modleaf-package target/release/modleaf dist/Modleaf.app target/release/text-utils
codesign --verify --strict --deep dist/Modleaf.app
open dist/Modleaf.app
```

打包工具使用本地临时签名（ad hoc），尚未做 Developer ID 签名或 Apple 公证。每次构建的代码身份可能变化，使用辅助功能时需核对系统授权。CI 也会生成带 SHA-256 校验值的测试压缩包。

### 在隔离目录试用一个插件

```sh
WORK="$(mktemp -d)"
WORK="$(cd "$WORK" && pwd -P)"
APP="$PWD/target/release/modleaf"
"$APP" --data-dir "$WORK/data" plugin install examples/text-utils/modleaf.json target/release/text-utils --trust
printf 'A\nA\nB\n' | "$APP" --data-dir "$WORK/data" plugin run example.textedit.tools unique
"$APP" --data-dir "$WORK/data" plugin list
```

输出中只保留一个 A 和一个 B。示例的目标应用是「文本编辑」，运行时使用你提供的文本。它不会读取已打开的文稿。

## 扩展与权限

- 宿主、窗口、命令行、打包工具、内置插件、SDK 和示例的应用代码均为 Rust。macOS 集成调用系统提供的框架。
- [外部插件](crates/runtime)通过版本化 JSON 协议在独立进程中处理手动调用。安装时记录指纹，运行前复核。**进程具有当前用户的权限，没有系统级沙箱。** 请先审核源码或确认发布方可信。目标应用标识只用于声明适配对象，不自动授予控制权限。
- [内置归档插件](crates/archive-kit)随宿主编译。每个应用有自己的目录和文件识别规则。[共享归档库](crates/archive)负责策略、传输、校验和恢复。外部命令插件不会自动接收凭据、归档库或聊天事件。
- 本机数据默认位于 `~/Library/Application Support/Modleaf`。文件名、相对路径、会话摘要和卡片关联可能包含私人信息。不要将此目录、真实归档或凭据提交到仓库。

## 开发验证

```sh
cargo fmt --all --check
cargo clippy --locked --workspace --all-features --all-targets -- -D warnings
cargo test --locked --workspace --all-features
cargo check --locked -p modleaf --no-default-features
```

测试使用临时目录、合成文件和本机回环服务。真实微信、受信任的传输测试端点、系统缩略图服务和大批量清单读取需要分别验证。详见 [归档验证说明](docs/ARCHIVE.md#开发验证)。

## 许可证

[MIT](LICENSE)。Modleaf 是独立项目，与以上第三方应用的运营方无隶属关系。
