//! Local association is independent of retrieval. No credential, storage
//! client or click capability crosses into this worker.
use anyhow::Result;
use leaf_archive::{HistoryJob, Settings, State, Task};
use serde::Serialize;

#[cfg(feature = "desktop")]
pub(crate) mod queue;

pub const EXPLICIT_IDLE: u64 = 10;
#[cfg(feature = "desktop")]
pub const BACKGROUND_IDLE: u64 = 75;

#[derive(Default, Serialize)]
pub(crate) struct Report {
    pub checked: usize,
    pub associated: usize,
    pub archive_only: usize,
    pub changed: usize,
    #[serde(skip)]
    pub finished: Vec<(String, String)>,
}

#[cfg(target_os = "macos")]
fn convert(c: &leaf_wx_observer::VisibleCard) -> leaf_archive::Card {
    leaf_archive::Card {
        chat: c.chat.clone(),
        name: c.name.clone(),
        size: c.size.clone(),
        minute: c.minute,
    }
}

#[cfg(target_os = "macos")]
fn associate(
    state: &State,
    s: &Settings,
    task: &Task,
    jobs: &[HistoryJob],
    idle: u64,
    explicit: bool,
    out: &mut Report,
) -> Result<()> {
    let _lock = leaf_archive::files::lock(&state.data.join("wechat/.lookup-lock"))?;
    let live =
        || !task.cancelled() && s.captures_cards() && state.settings().is_ok_and(|now| now == *s);
    leaf_wx_observer::with_search(idle, explicit, &live, |session| {
        for (index, job) in jobs.iter().enumerate() {
            task.update("核对微信原消息", "", index + 1, jobs.len(), 0, 0)?;
            let query = leaf_archive::card_name(job.disk_name());
            let evidence = session.check(&query, job.path(), |c| job.matches(&convert(c)))?;
            task.check()?;
            match evidence {
                None => {
                    state.keep_archive_only(job, task)?;
                    out.archive_only += 1;
                }
                Some((card, path)) => {
                    task.update("校验本机原件", "", index + 1, jobs.len(), 0, 0)?;
                    match state.associate_history(job, &convert(&card), &path, task) {
                        Ok(saved) => out.associated += usize::from(saved),
                        Err(_) => {
                            task.check()?;
                            out.changed += 1;
                        }
                    }
                }
            }
            out.checked += 1;
            let (target, id) = job.id();
            out.finished.push((target.into(), id.into()));
            if std::env::var_os("MODLEAF_TRACE").is_some() {
                eprintln!(
                    "[wechat] checked={} associated={} archive_only={} changed={}",
                    out.checked, out.associated, out.archive_only, out.changed
                );
            }
        }
        Ok(())
    })
}

#[cfg(not(target_os = "macos"))]
fn associate(
    _: &State,
    _: &Settings,
    _: &Task,
    _: &[HistoryJob],
    _: u64,
    _: bool,
    _: &mut Report,
) -> Result<()> {
    anyhow::bail!("微信搜索需要 macOS")
}

pub fn run_cli(state: &State, s: &Settings, task: &Task, jobs: Vec<HistoryJob>) -> Result<()> {
    let mut report = Report::default();
    let result = associate(state, s, task, &jobs, EXPLICIT_IDLE, true, &mut report);
    println!("{}", serde_json::to_string_pretty(&report)?);
    result
}
