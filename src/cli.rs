use anyhow::{Context, Result, bail, ensure};
use clap::{Args as Group, Parser, Subcommand};
use leaf_archive::*;
use modleaf_runtime::Runtime;
use serde::Serialize;
use std::{
    collections::BTreeSet,
    io::{self, Read},
    path::PathBuf,
};

#[derive(Parser)]
#[command(
    version,
    about = "Modleaf  •  macOS 应用插件平台。省略命令打开桌面窗口"
)]
pub struct Args {
    #[arg(long, global = true, help = "使用单独的 Modleaf 数据目录")]
    pub data_dir: Option<PathBuf>,
    #[arg(long, global = true, help = "归档位置的名称或完整标识")]
    pub profile: Option<String>,
    #[command(subcommand)]
    pub command: Option<Command>,
}
#[derive(Subcommand)]
pub enum Command {
    /// 管理内置和外部插件
    Plugin {
        #[command(subcommand)]
        action: Plugin,
    },
    /// 只读检查旧版清单，输出数量
    Audit { path: Option<PathBuf> },
    /// 导入 Harborleaf 清单。自己的定时任务默认暂停
    Import {
        path: Option<PathBuf>,
        #[arg(long)]
        mount: Option<PathBuf>,
    },
    /// 显示归档目标和当前状态
    Profiles,
    /// 只读测试位置和清单目录。不会上传，也不修改归档
    Probe,
    /// 在现有文件夹内创建或接入 Modleaf 归档位置
    Folder {
        path: PathBuf,
        #[arg(long, default_value = "本地归档")]
        label: String,
        #[command(flatten)]
        rules: Rules,
    },
    /// 连接 WebDAV 或 FTP、FTPS、SFTP。密码来自当前进程的 MODLEAF_PASSWORD
    Connect {
        endpoint: String,
        #[arg(long)]
        label: String,
        #[arg(long, default_value = "")]
        username: String,
        #[arg(long, default_value = "")]
        root: String,
        #[arg(long)]
        known_hosts: Option<PathBuf>,
        #[arg(long)]
        key_file: Option<PathBuf>,
        #[command(flatten)]
        rules: Rules,
    },
    /// 更改来源、定时任务和筛选条件
    Configure {
        #[command(flatten)]
        rules: Rules,
        #[arg(long)]
        scheduled: Option<bool>,
    },
    /// 选择一个应用的来源目录。省略路径时恢复默认
    Source {
        application: Source,
        path: Option<PathBuf>,
    },
    /// 仅扫描，绝不上传
    Scan {
        #[arg(long)]
        source: Option<Source>,
        #[arg(long)]
        details: bool,
    },
    /// 执行一次备份，保留原件
    Backup {
        #[arg(long)]
        source: Option<Source>,
    },
    /// 读取网盘清单，补回缺失的本机目录
    Sync,
    /// 搜索本机归档清单
    List {
        #[arg(default_value = "")]
        query: String,
        #[arg(long)]
        source: Option<Source>,
        #[arg(long)]
        missing: bool,
        #[arg(long)]
        media: Option<String>,
        #[arg(long)]
        from: Option<chrono::NaiveDate>,
        #[arg(long)]
        to: Option<chrono::NaiveDate>,
        #[arg(long)]
        all_versions: bool,
        #[arg(long, default_value_t = 50)]
        limit: usize,
    },
    /// 读回远端清单和完整内容，校验 SHA-256
    Verify { id: String },
    /// 下载临时预览副本
    Preview { id: String },
    /// 删除一份未编辑的预览，或清理所有到期预览
    Trim { id: Option<String> },
    /// 无覆盖地恢复到原位置，或下载到指定现有文件夹
    Restore {
        id: String,
        #[arg(long)]
        to: Option<PathBuf>,
    },
    /// 从原来的外接盘记录目录恢复 WhatsApp 附件
    RestoreExternal { folder: PathBuf },
    /// 释放已经远程复验的指定原件。必须显式确认并退出来源应用
    Release {
        #[arg(required = true)]
        ids: Vec<String>,
        #[arg(long)]
        confirm_remove_originals: bool,
        #[arg(long)]
        external: Option<PathBuf>,
    },
    /// 列出或恢复意外中断的释放操作
    Recover { id: Option<String> },
    /// 将指定文件与微信中的完整聊天名称、卡片文件名和显示大小关联
    Bind {
        id: String,
        #[arg(long)]
        chat: String,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        size: Option<String>,
    },
    /// 离线统计微信原卡片匹配情况。--refresh 会对照本机旧库补登记
    WechatIndex {
        #[arg(long)]
        refresh: bool,
    },
    /// 启用微信点开取回。--match-cards 仅为明确指定的聊天启用唯一匹配取回
    Recall {
        #[arg(long, conflicts_with = "off")]
        chat: Vec<String>,
        #[arg(long, conflicts_with = "off")]
        match_cards: bool,
        #[arg(long)]
        off: bool,
    },
    /// 运行微信点开取回监听，默认持续到退出
    Watch {
        #[arg(long)]
        seconds: Option<u64>,
    },
    /// 检查本机辅助功能授权和启用状态
    Doctor,
}
#[derive(Subcommand)]
pub enum Plugin {
    List,
    New {
        directory: PathBuf,
        #[arg(long)]
        id: String,
        #[arg(long)]
        target: String,
    },
    /// 安装可信的本机可执行文件。第三方进程拥有当前用户权限
    Install {
        manifest: PathBuf,
        executable: PathBuf,
        #[arg(long)]
        trust: bool,
    },
    Enable {
        id: String,
    },
    Disable {
        id: String,
    },
    Uninstall {
        id: String,
    },
    /// 只把用户指定的这份输入交给插件
    Run {
        id: String,
        action: String,
        #[arg(long)]
        input: Option<String>,
    },
}
#[derive(Group, Clone, Default)]
pub struct Rules {
    #[arg(
        long,
        value_delimiter = ',',
        help = "wechat,whatsapp,codex,claudeCode,outlook"
    )]
    sources: Option<Vec<Source>>,
    #[arg(
        long,
        value_delimiter = ',',
        help = "document,image,video,audio,session,resource"
    )]
    media: Option<Vec<String>>,
    #[arg(long)]
    min_days: Option<u32>,
    #[arg(long)]
    min_mib: Option<u64>,
    #[arg(long)]
    interval_hours: Option<u32>,
    #[arg(long)]
    cache_hours: Option<u32>,
    #[arg(long)]
    directory: Option<String>,
}
impl Rules {
    fn apply(&self, mut p: Policy) -> Result<Policy> {
        if let Some(v) = &self.sources {
            p.sources = v.iter().copied().collect();
        }
        if let Some(v) = &self.media {
            p.media =
                serde_json::from_value(serde_json::json!(v)).context("请指定有效的媒体类型")?
        }
        if let Some(v) = self.min_days {
            p.minimum_days = v
        }
        if let Some(v) = self.min_mib {
            p.minimum_mib = v
        }
        if let Some(v) = self.interval_hours {
            p.interval_hours = v
        }
        if let Some(v) = self.cache_hours {
            p.cache_hours = v
        }
        if let Some(v) = &self.directory {
            p.directory = v.clone()
        }
        p.validate()?;
        Ok(p)
    }
}
fn show_report(report: Report) -> Result<()> {
    print(&report)?;
    ensure!(report.issues.is_empty(), "部分归档操作未完成，见 issues");
    Ok(())
}
fn print(value: impl Serialize) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(&value)?);
    Ok(())
}
fn path(p: PathBuf) -> Result<PathBuf> {
    if p.is_absolute() {
        Ok(p)
    } else {
        Ok(std::env::current_dir()?.join(p))
    }
}
fn builtin(id: &str) -> Option<Source> {
    Source::ALL
        .into_iter()
        .find(|s| plugin(*s).manifest().id == id || s.key().eq_ignore_ascii_case(id))
}
fn plugins(state: &State, cmd: Plugin) -> Result<()> {
    let mut s = state.settings()?;
    let original = s.clone();
    let host = Runtime::new(&state.data);
    match cmd {
        Plugin::List => {
            let items:Vec<_>=Source::ALL.into_iter().map(|src|serde_json::json!({"manifest":plugin(src).manifest(),"enabled":!s.disabled.contains(&src)})).collect();
            print(serde_json::json!({"builtins":items,"installed":host.list()?}))
        }
        Plugin::New {
            directory,
            id,
            target,
        } => modleaf_runtime::scaffold(&path(directory)?, &id, &target),
        Plugin::Install {
            manifest,
            executable,
            trust,
        } => {
            ensure!(
                trust,
                "插件以你的用户权限运行。仅在已核实程序来源后使用 --trust"
            );
            print(host.install(&path(manifest)?, &path(executable)?)?)
        }
        Plugin::Uninstall { id } => host.uninstall(&id),
        Plugin::Run { id, action, input } => {
            let text = if let Some(input) = input {
                input
            } else {
                let mut input = String::new();
                io::stdin()
                    .lock()
                    .take((modleaf_sdk::LIMIT + 1) as u64)
                    .read_to_string(&mut input)?;
                input
            };
            println!("{}", host.run(&id, &action, &text)?);
            Ok(())
        }
        other => {
            let (id, on) = match other {
                Plugin::Enable { id } => (id, true),
                Plugin::Disable { id } => (id, false),
                _ => unreachable!(),
            };
            if let Some(src) = builtin(&id) {
                if on {
                    s.disabled.remove(&src);
                } else {
                    s.disabled.insert(src);
                    if src == Source::Wechat {
                        s.recall_enabled = false
                    }
                }
                state.save_checked(Some(&original), &s)
            } else {
                host.set_enabled(&id, on)
            }
        }
    }
}
fn add(state: &State, s: &mut Settings, mut p: Profile) -> Result<()> {
    let old_settings = s.clone();
    if let Some(old) = s.profiles.iter().find(|q| q.target == p.target) {
        ensure!(
            !old.backend.writable(),
            "这个目标已经存在，请使用 configure 修改策略"
        );
        if p.policy.sources.is_empty() {
            p.policy = old.policy.clone();
        }
        p.previous = old.previous.clone();
    }
    s.upsert(p)?;
    state.save_checked(Some(&old_settings), s)?;
    println!("归档位置已保存，未上传任何文件");
    Ok(())
}
pub fn run(state: &State, key: Option<&str>, cmd: Command) -> Result<()> {
    let task = Task::default();
    let mut s = state.settings()?;
    let original = s.clone();
    match cmd{
        Command::Plugin{action}=>return plugins(state,action),
        Command::Audit{path:root}=>{let r=audit(&root.map(path).transpose()?.unwrap_or_else(||state.legacy()))?;print(&r)?;ensure!(r.invalid==0,"部分清单损坏");return Ok(())}
        Command::Import{path:root,mount}=>return print(state.import(&root.map(path).transpose()?.unwrap_or_else(||state.legacy()),mount.map(path).transpose()?.as_deref())?),
        Command::Profiles=>return print(s.profiles.iter().map(|p|serde_json::json!({"name":p.label,"target":p.target,"kind":p.backend.label(),"scheduled":p.policy.scheduled,"sources":p.policy.sources,"records":state.inventory(&p.target).map(|(l,_)|l.len()).ok()})).collect::<Vec<_>>()),
        Command::Folder{path:base,label,rules}=>return add(state,&mut s,Profile::folder(label,&path(base)?,rules.apply(Policy::default())?)?),
        Command::Connect{endpoint,label,username,root,known_hosts,key_file,rules}=>{
            let n=Network{endpoint,username,root,known_hosts,key_file};
            return add(state,&mut s,Profile::server(label,n,rules.apply(Policy::default())?)?)
        }
        Command::Source{application,path:base}=>{
            if application==Source::Wechat {s.recall_enabled=false;}
            if let Some(folder)=base{let folder=files::absolute(&path(folder)?)?;files::directory(&folder,false)?;s.roots.insert(application,folder);state.source(&s,application)?;}
            else{s.roots.remove(&application);}
            return state.save_checked(Some(&original),&s)
        }
        Command::Doctor=>return print(serde_json::json!({
            "accessibility":leaf_wx_observer::trusted(),
            "bindings":s.wechat.len(),
            "enabled":s.recall_enabled,
            "profiles":s.profiles.len(),
            "match_cards":s.match_cards,
            "trusted_chats":s.trusted_chats.len(),
        })),
        Command::Watch{seconds}=>return crate::watcher::watch(state,&s,seconds,key),
        Command::WechatIndex{refresh}=>return print(state.wechat_index(refresh, &task)?),
        Command::Recall{chat,match_cards,off}=>{
            if off {s.recall_enabled=false;} else {
                ensure!(!s.disabled.contains(&Source::Wechat) && !s.roots.contains_key(&Source::Wechat), "请启用微信插件并使用默认目录");
                ensure!(!chat.is_empty() && chat.iter().all(|c|valid_chat(c)), "请用 --chat 明确指定聊天名称，不能留空");
                if match_cards {
                    s.trusted_chats=chat.into_iter().collect();
                } else {
                    ensure!(chat.len()==1 && s.wechat.iter().any(|b|b.chat==chat[0]), "请选择一个已关联的聊天，或用 --match-cards 开启指定聊天自动匹配");
                    s.chat=chat[0].clone();
                }
                s.match_cards=match_cards;s.recall_enabled=true;
            }
            return state.save_checked(Some(&original),&s)
        }
        _=>{}
    }
    let p = s.selected(key)?.clone();
    let row = |id: &str| state.record(&p.target, id);
    let remote = || state.connect(&p, &crate::secret(&s, &p)?, &task);
    match cmd {
        Command::Configure { rules, scheduled } => {
            ensure!(
                rules.directory.is_none(),
                "归档目录与目标身份绑定，请新建位置"
            );
            let mut p = p.clone();
            if let Some(active) = scheduled {
                p.policy.scheduled = active
            }
            p.policy = rules.apply(p.policy)?;
            s.upsert(p)?;
            state.save_checked(Some(&original), &s)
        }
        Command::Scan { source, details } => {
            let mut policy = s.active_policy(&p);
            if let Some(source) = source {
                policy.sources = BTreeSet::from([source])
            }
            let report = state.scan(&s, &policy, &task)?;
            if details {
                return print(report);
            }
            print(
                serde_json::json!({"checked":report.checked,"files":report.candidates.len(),"bytes":report.candidates.iter().map(|r|r.stamp.size).sum::<u64>(),"issues":report.issues}),
            )
        }
        Command::Probe => {
            let ready = p.probe(&crate::secret(&s, &p)?)?;
            print(
                serde_json::json!({"accessible":true,"records_directory":ready,"protocol":p.backend.label()}),
            )
        }
        Command::Backup { source } => show_report(remote()?.backup(source)?),
        Command::Sync => show_report(remote()?.sync()?),
        Command::List {
            query,
            source,
            missing,
            limit,
            all_versions,
            media,
            from,
            to,
        } => {
            let search = Search::new(&query);
            ensure!(
                !matches!((from,to),(Some(a),Some(b)) if a>b),
                "起始日期晚于结束日期"
            );
            let media: Option<Media> = media
                .map(|v| serde_json::from_value(serde_json::json!(v)))
                .transpose()?;
            let (mut rows, bad) = state.inventory(&p.target)?;
            if bad > 0 {
                eprintln!("另有 {bad} 条记录无法读取，请同步网盘清单");
            }
            if !all_versions {
                rows = gallery(rows)
            }
            let mut ranked: Vec<_> = rows
                .iter()
                .filter(|r| {
                    source.is_none_or(|a| a == r.source) && media.is_none_or(|a| a == r.media())
                })
                .filter_map(|r| {
                    if from.is_some() || to.is_some() {
                        let d = chrono::DateTime::from_timestamp(r.stamp.mtime, 0)?
                            .with_timezone(&chrono::Local)
                            .date_naive();
                        if from.is_some_and(|x| d < x) || to.is_some_and(|x| d > x) {
                            return None;
                        }
                    }
                    Some((search.rank(r)?, r))
                })
                .collect();
            ranked.sort_by_key(|(rank, _)| std::cmp::Reverse(*rank));
            for (_, r) in ranked
                .into_iter()
                .filter(|(_, r)| !missing || state.presence(&s, r, false) == Presence::Missing)
                .take(limit)
            {
                println!(
                    "{}  {}  {} B  {}  {}",
                    r.id,
                    r.source.label(),
                    r.bytes,
                    state.presence(&s, r, false).label(),
                    r.title()
                );
            }
            Ok(())
        }
        Command::Verify { id } => {
            remote()?.verify(&row(&id)?)?;
            println!("清单、文件长度与 SHA-256 一致");
            Ok(())
        }
        Command::Preview { id } => {
            let r = row(&id)?;
            let path = match state.cached_preview(&r)? {
                Some(file) => file,
                None => remote()?.preview(&r)?,
            };
            println!("{}", path.display());
            Ok(())
        }
        Command::Trim { id } => print(if let Some(id) = id {
            usize::from(state.remove_preview(&row(&id)?)?)
        } else {
            state.trim(&p, chrono::Utc::now().timestamp())?
        }),
        Command::Restore { id, to } => {
            let r = row(&id)?;
            let restored = if let Some(dir) = to {
                remote()?.export(&r, &path(dir)?)?
            } else {
                remote()?.restore(&r)?
            };
            println!("{}", restored.display());
            Ok(())
        }
        Command::RestoreExternal { folder } => {
            println!(
                "{}",
                state
                    .external_restore(&s, &p.target, &path(folder)?, &task)?
                    .display()
            );
            Ok(())
        }
        Command::Release {
            ids,
            confirm_remove_originals,
            external,
        } => {
            ensure!(
                confirm_remove_originals,
                "释放后将删除所选的本机原件。确认后请加 --confirm-remove-originals"
            );
            let rows = ids.iter().map(|id| row(id)).collect::<Result<Vec<_>>>()?;
            let report = remote()?.release(&rows, external.map(path).transpose()?.as_deref())?;
            print(&report)?;
            ensure!(report.issues.is_empty(), "有文件未释放");
            Ok(())
        }
        Command::Recover { id } => {
            if let Some(id) = id {
                let path = match state.recover_local(&p, &id)? {
                    Some(path) => path,
                    None => remote()?.recover(&id)?,
                };
                println!("{}", path.display());
                Ok(())
            } else {
                print(
                    state
                        .pending(&p.target)?
                        .into_iter()
                        .map(|r| r.id)
                        .collect::<Vec<_>>(),
                )
            }
        }
        Command::Bind {
            id,
            chat,
            name,
            size,
        } => {
            let r = row(&id)?;
            s.bind(Binding::for_record(
                &r,
                &chat,
                &name.unwrap_or_else(|| card_name(r.name())),
                &size.unwrap_or_else(|| display_size(r.bytes)),
            )?)?;
            if s.match_cards {
                s.match_cards = false;
                s.recall_enabled = false;
                s.chat = chat;
            }
            state.save_checked(Some(&original), &s)
        }
        _ => bail!("未知的操作"),
    }
}
