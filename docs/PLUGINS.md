# Modleaf 插件开发指南

Modleaf 是一个用 Rust 编写的宿主程序，用来为 Mac 上的各个应用加载增强插件。归档是它提供的第一项能力。本文说明两类插件的区别、外部命令插件的 JSON 协议、权限与限制，并给出一套可以直接复制执行的流程，从构建示例插件一直到卸载和用脚手架起步。最后一节介绍如何为归档能力增加新的内置来源。

文中的命令、标识、字段和报错原文都取自当前源码，涉及的实现位置有 `crates/sdk`、`crates/runtime`、`crates/archive-kit`、`plugins/`、`examples/text-utils` 和 `src/cli.rs`。

## 两类插件

| 项目 | 内置归档插件 | 外部命令插件 |
| --- | --- | --- |
| 源码位置 | `plugins/<名称>` 下的 Rust 库，实现 `leaf_archive_kit::ArchivePlugin` | 独立的 Rust 可执行程序，调用 `modleaf_sdk::serve` |
| 交付方式 | 随 Modleaf 一起编译，不能单独安装 | 用 `modleaf plugin install` 安装清单和本机可执行文件 |
| 插件标识 | 固定为 `org.modleaf.<来源键>.archive` | 由清单 `id` 决定，`org.modleaf` 及其下的所有标识均为保留，不区分大小写 |
| 启用与停用 | `plugin enable` 和 `plugin disable`，可用来源键或完整标识，状态写入数据目录的 `settings.json` | `plugin enable` 和 `plugin disable`，状态写入该插件的 `installation.json` |
| 卸载 | 不能卸载，`plugin uninstall` 会报 `plug-in ID is invalid or reserved` | `plugin uninstall <id>` |
| 执行方式 | 宿主在 `scan`、`backup`、`restore`、`release`、`recall` 等归档命令中调用插件的判定函数 | 用户用 `plugin run <id> <action>` 明确触发，单次启动一个子进程 |
| 能接触的数据 | 只回答“从哪个目录找”和“哪些路径算可归档文件”，归档库、恢复日志和目标凭据只由宿主持有 | 宿主只发送协议字段和本次输入。外部程序仍以当前用户身份运行，须信任其代码 |

`modleaf plugin list` 会同时列出两类插件。输出 JSON 的 `builtins` 数组对应内置归档插件，`installed` 数组对应已安装的外部命令插件。

## 在 Mac 窗口里试用

1. 打开「插件中心 → 本地插件」。应用包附带 Text Tools 时，可以直接点击「预览并安装示例」。核对名称、目标应用、操作和程序指纹后再信任安装。
2. 输入几行含重复项的文本，选中去重操作，点击运行或按 ⌘↩。结果可复制。停用后无法运行，移除时会先要求确认。
3. 想开发自己的插件时，用「开发工具 → 创建 Rust 项目」填写插件标识和目标应用的包标识，选择上级文件夹。Modleaf 会在其中新建项目。
4. 在该项目目录运行 `cargo build --release`。回到同一页面点「载入已构建项目」，核对清单与程序，确认安装。重启后也可在「安装本地插件」中分别选择 `modleaf.json` 和 `target/release/modleaf-local-plugin`。

## 环境要求

- 宿主根包在 `Cargo.toml` 中声明 `rust-version = "1.95"`，构建 Modleaf 本身需要 Rust 1.95 或更新版本。
- 外部命令插件的运行时只在 macOS 和 Linux 上编译实际实现，其他平台上相关命令会报 `local plug-ins require macOS or Linux`。运行时 README 注明 Linux 实现尚未在 Linux 主机上验证。
- 默认特性 `desktop` 会编译桌面窗口。本文的流程只需要命令行，因此使用 `--no-default-features` 构建。命令行构建在省略子命令时会提示 `当前为命令行构建，可用 --help 查看命令`。

## 可复制的完整流程

以下命令都在 Modleaf 仓库根目录执行，所有插件状态都写入一个新建的临时数据目录，不会碰到默认数据目录 `~/Library/Application Support/Modleaf`。

### 1. 构建宿主和示例插件

```sh
cargo build --no-default-features
cargo build -p text-utils
MODLEAF="$PWD/target/debug/modleaf"
```

`examples/text-utils` 是一个最小的外部命令插件。它的清单 `examples/text-utils/modleaf.json` 声明了 `compact`（合并空行）和 `unique`（按行去重）两个动作，构建产物是 `target/debug/text-utils`。

### 2. 准备隔离的临时数据目录

```sh
WORK="$(mktemp -d)"
WORK="$(cd "$WORK" && pwd -P)"
DATA="$WORK/data"
```

第二行把路径换成不含符号链接的真实路径。macOS 上 `mktemp -d` 返回的 `/var/...` 经过符号链接，而安装命令会逐级打开清单和程序所在的目录并拒绝跟随符号链接，遇到这种路径会报 `Not a directory (os error 20)`。之后每条命令都带上全局参数 `--data-dir "$DATA"`，宿主会在第一次使用时创建这个目录。

### 3. 安装

```sh
"$MODLEAF" --data-dir "$DATA" plugin install examples/text-utils/modleaf.json target/debug/text-utils --trust
```

安装成功后会输出清单、`"enabled": true` 和程序的 SHA-256。省略 `--trust` 时命令拒绝执行，并提示 `插件以你的用户权限运行。仅在已核实程序来源后使用 --trust`。同一个标识再次安装会报 `a conflicting plug-in ID is already installed`。相对路径按当前工作目录解析。

### 4. 查看列表

```sh
"$MODLEAF" --data-dir "$DATA" plugin list
```

列出插件不会启动任何插件程序。

### 5. 运行

```sh
"$MODLEAF" --data-dir "$DATA" plugin run example.textedit.tools unique --input "$(printf 'one\ntwo\none')"
printf 'x\n\n\n\ny\n' | "$MODLEAF" --data-dir "$DATA" plugin run example.textedit.tools compact
```

第一条输出 `one` 和 `two` 两行。第二条从标准输入读取文本，输出 `x`、一个空行和 `y`。省略 `--input` 时宿主读取标准输入，输入必须是 UTF-8 文本。插件返回的 `text` 会原样打印到标准输出，末尾附加一个换行。

调用未在清单中声明的动作会报 `plug-in action is not declared`。

### 6. 停用和重新启用

```sh
"$MODLEAF" --data-dir "$DATA" plugin disable example.textedit.tools
"$MODLEAF" --data-dir "$DATA" plugin run example.textedit.tools unique --input "a"
"$MODLEAF" --data-dir "$DATA" plugin enable example.textedit.tools
```

停用后的第二条命令会报 `plug-in is disabled`。启用和停用只改写安装元数据中的 `enabled`，不会动程序文件，也不会启动程序。

### 7. 卸载

```sh
"$MODLEAF" --data-dir "$DATA" plugin uninstall example.textedit.tools
"$MODLEAF" --data-dir "$DATA" plugin list
```

卸载后 `installed` 为空数组。卸载必须使用与安装时完全相同的大小写，例如 `EXAMPLE.textedit.tools` 会报 `use the exact installed plug-in ID`。

### 8. 用脚手架创建自己的插件

```sh
"$MODLEAF" --data-dir "$DATA" plugin new "$WORK/my-plugin" --id example.textedit.mytools --target com.apple.TextEdit
(cd "$WORK/my-plugin" && cargo build --offline)
"$MODLEAF" --data-dir "$DATA" plugin install "$WORK/my-plugin/modleaf.json" "$WORK/my-plugin/target/debug/modleaf-local-plugin" --trust
"$MODLEAF" --data-dir "$DATA" plugin run example.textedit.mytools unique --input "$(printf 'one\ntwo\none')"
"$MODLEAF" --data-dir "$DATA" plugin uninstall example.textedit.mytools
```

`plugin new` 生成的项目可以脱离 Modleaf 源码树独立构建，结构如下。

```text
my-plugin/
├── Cargo.toml        包名 modleaf-local-plugin，自带空的 [workspace]
├── README.md
├── modleaf.json      使用 --id 和 --target，名称与说明为英文占位文本
├── src/main.rs       与 examples/text-utils/src/main.rs 相同
└── sdk/              modleaf-sdk 源码副本（去掉了单元测试）、Cargo.toml 和 LICENSE
```

几点需要注意。

- 目标目录必须尚不存在，否则报 `File exists (os error 17)`。生成过程先写入同级的临时目录，完成后再整体改名，目录权限为 0700。
- `--id` 不能是保留标识，`--target` 也必须符合标识规则，否则报 `invalid plug-in or target ID`。
- `cargo build --offline` 需要本机 Cargo 缓存里已有 SDK 依赖的 `serde` 和 `serde_json`。没有缓存时去掉 `--offline` 联网构建。
- 生成后请修改 `modleaf.json` 的 `name`、`description` 和 `actions`，并在 `src/main.rs` 中按动作 `id` 实现处理逻辑。

### 9. 清理

```sh
rm -rf "$WORK"
```

临时目录中只有本流程产生的数据目录和脚手架项目。

## JSON 单次协议

每次 `plugin run` 都会启动一次插件程序，经由标准输入写入一个请求，再从标准输出读取一个响应，然后结束进程。协议版本常量为 `modleaf_sdk::API = 1`，请求和响应各自的上限为 `modleaf_sdk::LIMIT`，即 512 KiB。

### 清单 modleaf.json

```json
{
  "api": 1,
  "id": "example.textedit.tools",
  "name": "Text Tools",
  "version": "1.0.0",
  "target": "com.apple.TextEdit",
  "description": "整理手动输入的文字，合并空行或按行去重。不会读取打开的文稿。",
  "actions": [
    {"id": "compact", "label": "合并空行"},
    {"id": "unique", "label": "按行去重"}
  ]
}
```

`Manifest::validate` 与安装时的检查规则如下。

- `api` 必须等于 1。清单中出现未定义的字段会被拒绝。
- `id`、`version`、`target` 和每个动作的 `id` 都要符合标识规则，长度 1 到 80 字节，只含 ASCII 字母、数字、`-`、`.`、`_`，以字母或数字开头，不含 `..`，不以 `.` 结尾。
- `target` 填写目标应用的 Bundle ID，例如 `com.apple.TextEdit`。
- `name` 和每个动作的 `label` 不能为空，最长 160 字节。`description` 不能为空，最长 1024 字节。这三类文本都不能含控制字符。
- `actions` 有 1 到 32 个，动作 `id` 不能重复。
- 外部插件的 `id` 不能是 `org.modleaf` 或以 `org.modleaf.` 开头，大小写不影响判断。
- 清单文件本身最大 64 KiB。

### 请求

宿主写入插件标准输入的内容是一个 JSON 对象。

```json
{"api":1,"plugin":"example.textedit.tools","target":"com.apple.TextEdit","action":"unique","input":"a\na\nb"}
```

`plugin` 和 `target` 取自已安装的清单，`action` 是用户选择的动作，`input` 是用户提供的文本。写完后宿主关闭插件的标准输入。

### 响应

插件在标准输出写出一个 JSON 对象，然后以退出码 0 结束。

```json
{"api":1,"plugin":"example.textedit.tools","action":"unique","ok":true,"text":"a\nb"}
```

宿主按以下条件接受响应。

- 标准输出只能包含这一个对象。多余字段、重复字段或对象之后的额外文本都会被判为 `malformed plug-in response`。
- `api`、`plugin`、`action` 必须与请求一致，否则报 `plug-in returned an unexpected protocol response`。
- `ok` 为 `false` 时宿主报 `plug-in rejected the input`，不会显示插件给出的 `text`。
- 进程退出码非 0 时报 `plug-in exited unsuccessfully`。
- 标准错误输出被丢弃，所以插件的诊断信息不会出现在宿主输出中。

### 用 SDK 实现

`modleaf_sdk::serve(manifest, handle)` 已经处理完上面的协议。示例插件的全部代码如下。

```rust
use std::collections::HashSet;
fn main() -> std::io::Result<()> {
    modleaf_sdk::serve(include_str!("../modleaf.json"), |action, input| {
        let mut seen = HashSet::new();
        let mut blank = true;
        let lines: Vec<_> = input.lines().map(str::trim_end).filter(|line| match action {
            "unique" => seen.insert(*line),
            _ => {
                let keep = !line.is_empty() || !blank;
                blank = line.is_empty();
                keep
            }
        }).collect();
        Ok(lines.join("\n").trim_end().to_owned())
    })
}
```

`serve` 依次完成这些工作。

1. 解析并校验编译进程序的清单。
2. 从标准输入最多读取 512 KiB，超出时报 `Input too large`。
3. 检查请求的 `api`、`plugin`、`target` 与清单一致，并且 `action` 已经声明，否则报 `Unknown command or plugin`。
4. 调用 `handle(action, input)`。返回 `Ok(text)` 时写出 `ok: true` 的响应，返回 `Err(text)` 时写出 `ok: false` 的响应。
5. 响应序列化后超过 512 KiB 时报 `Output too large`。

在 `serve` 内部出错时程序以非 0 退出码结束，宿主会报 `plug-in exited unsuccessfully`。

开发时可以绕过宿主，直接把请求交给构建好的程序检查协议。

```sh
printf '%s' '{"api":1,"plugin":"example.textedit.tools","target":"com.apple.TextEdit","action":"unique","input":"a\na\nb"}' | target/debug/text-utils
```

## 权限和限制

### 安全边界

外部插件运行时**没有操作系统沙箱**。插件程序以运行 Modleaf 的用户身份执行，能访问该用户能访问的文件和网络服务。宿主的摘要校验、空环境变量和超时都不会收窄这些权限。因此安装命令要求显式加上 `--trust`，只应安装来源可信、内容已核实的程序。

安装记录的 SHA-256 只能发现安装后文件被改动，无法证明作者身份，也无法防御同一账户已经被入侵的情况。

### 安装时的检查

- 可执行文件必须带有可执行权限，大小在 4 字节到 128 MiB 之间，并且是本平台的原生程序。macOS 上必须是 Mach-O 文件，Linux 上必须是 ELF 文件。脚本会被拒绝，报 `plug-ins must be native executables for this platform`。
- 安装只复制清单和这一个程序。程序运行时不能依赖同目录下的其他资源文件。
- 清单和程序所在目录的路径中不能有符号链接。
- 同一数据目录最多安装 256 个外部插件。标识冲突按不区分大小写判断。

### 安装后的目录结构

```text
<数据目录>/plugins/
├── .lock
└── <插件 id>/
    ├── installation.json   版本、启用状态、程序和清单的 SHA-256
    ├── modleaf.json        安装时的清单原文
    └── program             程序副本，权限 0500
```

`plugins` 和每个插件目录的权限都是 0700，其余文件为 0600。宿主读取时要求这些文件属于当前用户、没有组和其他用户权限、只有一个硬链接，并且不跟随符号链接。手工改动清单或程序后，运行会报 `installed plug-in manifest was changed` 或 `installed plug-in executable was changed`。

同一时刻只允许一个插件管理操作持有 `.lock`。另一个操作同时进行时会报 `another plug-in operation is in progress`。

### 运行时的限制

- 每次运行前，宿主把程序复制到 `plugins` 下新建的私有临时目录，校验摘要后从那里启动，工作目录也是这个临时目录，运行结束后删除。
- 宿主直接启动程序，不经过 shell，也不搜索 `PATH`。参数只有程序路径，环境变量为空。
- 子进程在独立的进程组中运行，时限 5 秒，超时报 `plug-in execution timed out`。结束时宿主终止整个进程组。刻意脱离进程组的后代进程不受这项清理约束。
- 请求和响应各自不超过 512 KiB。输入过大时报 `invalid or oversized plug-in request`，输出过大时报 `plug-in output exceeded the protocol limit`。
- 列出、安装、启用、停用和卸载都不会启动插件程序。
- 卸载只删除 `installation.json`、`modleaf.json` 和 `program` 这三个文件以及空的插件目录。目录中多出或缺少文件时卸载会停止，并报 `plug-in installation contains unexpected or missing files`。
- `plugin run` 只能运行外部插件。内置归档插件的标识属于保留范围，用它运行会报 `plug-in ID is invalid or reserved`。

## 内置归档插件

### 现有来源

| 来源键 | 插件标识 | 目标应用 | 默认来源目录 | 清单中的动作 |
| --- | --- | --- | --- | --- |
| `wechat` | `org.modleaf.wechat.archive` | `com.tencent.xinWeChat` | `~/Library/Containers/com.tencent.xinWeChat/Data/Documents/xwechat_files` | scan、archive、restore、release、recall |
| `whatsapp` | `org.modleaf.whatsapp.archive` | `net.whatsapp.WhatsApp` | `~/Library/Group Containers/group.net.whatsapp.WhatsApp.shared/Message/Media` | scan、archive、restore、release |
| `codex` | `org.modleaf.codex.archive` | `com.openai.codex` | `CODEX_HOME`，未设置时为 `~/.codex` | scan、archive、restore |
| `claudeCode` | `org.modleaf.claudeCode.archive` | `com.anthropic.claudefordesktop` | `CLAUDE_CONFIG_DIR`，未设置时为 `~/.claude` | scan、archive、restore |
| `outlook` | `org.modleaf.outlook.archive` | `com.microsoft.Outlook` | 无默认目录，需要用 `modleaf source outlook <文件夹>` 指定另存附件的文件夹 | scan、archive、restore |

`CODEX_HOME` 和 `CLAUDE_CONFIG_DIR` 只在取值为绝对路径时生效。任何来源都可以用 `modleaf source <来源键> <文件夹>` 改用自选目录，省略文件夹则恢复默认目录。

清单中的动作由 `ArchivePlugin::manifest` 自动生成。所有来源都有 scan、archive、restore。`release_supported` 返回 `true` 的来源增加 release，微信另外增加 recall。这些动作用于在列表和界面中描述能力，实际工作由宿主的 `scan`、`backup`、`restore`、`release`、`recall` 等命令完成。

### 启用和停用

```sh
"$MODLEAF" --data-dir "$DATA" plugin disable whatsapp
"$MODLEAF" --data-dir "$DATA" plugin enable org.modleaf.whatsapp.archive
```

两种写法等价，来源键不区分大小写。停用会把来源写进 `settings.json` 的 `disabled` 列表，扫描时跳过该来源。停用微信时还会同时关闭微信点开取回。

### 插件与宿主的分工

内置归档插件实现 `ArchivePlugin` 的以下方法。

| 方法 | 作用 |
| --- | --- |
| `source` | 返回对应的 `Source` |
| `bundle` | 返回目标应用的 Bundle ID，用作清单 `target` |
| `description` | 中文说明，用作清单 `description` |
| `root` | 根据用户主目录返回默认来源目录，返回 `None` 表示必须由用户指定 |
| `descend` | 判断扫描时是否进入某个子目录 |
| `classify` | 判断某个文件是否可归档以及属于哪种媒体类型 |
| `release_supported` | 可选，默认 `false`，返回 `true` 时允许释放空间 |

`descend` 和 `classify` 收到的是相对来源目录的路径分段。宿主先用 `parts` 检查路径，每段不能为空、不能以 `.` 开头、不能含 `/` 或 `\` 或控制字符，单段最长 1024 字节，最多 64 段，总长不超过 4096 字节。不符合要求的路径直接跳过，不会交给插件。

`classify` 返回 `Kind`。普通文件用 `Kind::file(media)`，媒体类型有 `Document`、`Image`、`Video`、`Audio`、`Session`、`Resource`。会话文件和附属文件用 `Kind::session(id, project, media, compressed)`，其中 `id` 必须是规范格式的 UUID，否则返回 `None`。

`leaf_archive_kit` 还提供这些辅助函数，`extension` 取小写扩展名，`document` 判断常见文档扩展名，`attachment` 把常见图片、视频、音频和文档扩展名映射为 `Kind`，`identifier` 校验 UUID，`override_dir` 读取环境变量指定的目录。

归档库、恢复日志和目标位置的凭据只由宿主管理，内置插件接触不到。

## 扩展内置来源

新增一个归档来源需要改动以下位置。下文用 `example` 作为示例来源名，实际使用时换成真实名称。

### 1. 在 archive-kit 中登记来源

编辑 `crates/archive-kit/src/lib.rs`。

- 在 `Source` 枚举末尾增加变体，例如 `Example`。序列化名称按 camelCase 生成。`Source` 派生了排序，扫描结果的排序会用到它，追加在末尾可以保持现有来源的相对顺序。
- 把新变体加入 `Source::ALL`，并把数组长度从 `5` 改成 `6`。
- 在 `key` 中返回来源键，例如 `"example"`。插件标识会自动成为 `org.modleaf.example.archive`。
- 在 `label` 中返回显示名称。
- 新来源以会话为单位归档时，在 `session` 中把它加入匹配。归档记录会检查 `session()` 的取值与记录是否带有会话元数据一致，所以会话型来源的 `classify` 应当用 `Kind::session` 返回结果，并且需要完成第 4 步中的元数据解析。

`FromStr` 会自动接受新的来源键和显示名称，所以 `--source`、`source` 和 `plugin enable` 等命令无需另外修改解析逻辑。

### 2. 新建插件 crate

工作区的 `members` 已经包含 `plugins/*`，新目录会自动成为成员。

`plugins/example/Cargo.toml`

```toml
[package]
name = "leaf-example"
edition = "2024"
version = "0.1.0"
license = "MIT"
publish = false

[dependencies]
leaf-archive-kit = {path="../../crates/archive-kit"}
```

`plugins/example/src/lib.rs`

```rust
use leaf_archive_kit::*;
use std::path::{Path,PathBuf};
pub struct Example;
impl ArchivePlugin for Example{
    fn source(&self)->Source{Source::Example}
    fn bundle(&self)->&'static str{"com.example.App"}
    fn description(&self)->&'static str{"归档示例应用保存的附件。保留原件。"}
    fn root(&self,home:&Path)->Option<PathBuf>{Some(home.join("Library/Application Support/Example/Attachments"))}
    fn classify(&self,p:&[&str])->Option<Kind>{attachment(&extension(p.last()?))}
    fn descend(&self,p:&[&str])->bool{p.len()<64}
}
```

这里的 Bundle ID、目录和说明都是占位内容。现有插件可作为参考，`plugins/whatsapp` 是按扩展名筛选附件的最简写法，`plugins/codex` 和 `plugins/claude-code` 展示了会话文件的匹配方式，`plugins/outlook` 展示了没有默认目录的情况。

### 3. 在归档实现中注册

- 在 `crates/archive/Cargo.toml` 的依赖中加入 `leaf-example = { path = "../../plugins/example" }`。
- 在 `crates/archive/src/lib.rs` 的 `plugin` 函数中增加分支 `Source::Example=>&leaf_example::Example`。

`plugin` 中的 `match` 没有通配分支，漏掉这一步时编译会失败。

### 4. 检查依赖来源的特殊处理

宿主中有几处按具体来源分别处理，新增来源时需要逐一判断是否要补充。

- `crates/archive/src/session.rs` 的 `metadata` 只能读取 Codex 和 Claude Code 的会话元数据，其他来源会报 `未支持的会话类型`。新来源返回 `Media::Session` 时，需要在这里增加解析分支。
- `crates/archive/src/search.rs` 为微信、Claude Code 和 Outlook 补充了额外的搜索词，可以按需为新来源补充。
- `crates/archive/src/catalog.rs` 的 `source` 对 Outlook 的来源目录做了额外限制。新来源如果需要类似限制，也写在这里。
- `src/cli.rs` 中 `Rules` 的 `--sources` 帮助文本列出了所有来源键，需要手动加入新键。

### 5. 验证

```sh
cargo test -p leaf-example -p leaf-archive-kit -p leaf-archive
cargo build --no-default-features
"$MODLEAF" --data-dir "$DATA" plugin list
```

`plugin list` 的 `builtins` 中应出现 `org.modleaf.example.archive`。再用 `modleaf source example <合成测试目录>` 指向一个只含合成文件的目录，并用 `modleaf scan --source example --details` 检查扫描结果。`scan` 需要先用 `folder` 或 `connect` 配置一个归档位置，扫描本身不会上传文件。
