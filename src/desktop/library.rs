use super::*;

const PAGE: usize = 9;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum CardFilter {
    Status(CardStatus),
    Historical,
    Manual,
}
impl CardFilter {
    fn accepts(self, status: CardStatus, index: &WeChatIndex, row: &Record) -> bool {
        match self {
            Self::Historical => index.historical_match(row),
            Self::Status(expected) => expected == status,
            Self::Manual => !matches!(status, CardStatus::Present | CardStatus::Missing),
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Status(status) => status.label(),
            Self::Historical => "历史匹配",
            Self::Manual => "仅归档 · 手动取回",
        }
    }
}

#[derive(PartialEq, Eq, Default, Clone, Copy)]
enum Sort {
    #[default]
    Recent,
    Size,
    Name,
    Archived,
}
impl Sort {
    fn label(self) -> &'static str {
        match self {
            Self::Recent => "修改时间",
            Self::Size => "文件大小",
            Self::Name => "名称",
            Self::Archived => "归档时间",
        }
    }
}
#[derive(PartialEq, Eq, Clone, Default)]
struct Filter {
    query: String,
    src: Option<Source>,
    media: Option<Media>,
    only_missing: bool,
    card: Option<CardFilter>,
    all: bool,
    sort: Sort,
    dates: bool,
    from: String,
    to: String,
}
#[derive(Default)]
pub(super) struct Index {
    pub target: String,
    items: Vec<Record>,
    shown: BTreeSet<String>,
    availability: Vec<Presence>,
    missing: Vec<bool>,
    bad: usize,
    pending: Vec<Record>,
}
pub(super) enum Update {
    Initial(Index),
    Saved(Box<Record>, Presence),
}
impl Index {
    pub fn load(state: &State, s: &Settings, p: &Profile, task: &Task) -> Result<Self> {
        let (items, bad) = state.inventory(&p.target)?;
        let mut availability = Vec::with_capacity(items.len());
        let mut missing = Vec::with_capacity(items.len());
        let shown = gallery(items.clone()).into_iter().map(|r| r.id).collect();
        for (i, r) in items.iter().enumerate() {
            if i % 30 == 0 {
                task.update("检查本机文件位置", "", i, items.len(), 0, 0)?;
            }
            let status = state.presence(s, r, false);
            missing.push(
                status == Presence::Missing
                    || status == Presence::Changed
                        && r.paths.len() > 1
                        && state
                            .paths(s, r)?
                            .iter()
                            .any(|path| matches!(files::maybe(path), Ok(None))),
            );
            availability.push(status);
        }
        let pending = state.pending(&p.target)?;
        Ok(Self {
            target: p.target.clone(),
            items,
            shown,
            availability,
            missing,
            bad,
            pending,
        })
    }
}
#[derive(Default)]
pub(super) struct Library {
    pub thumbnails: thumbnails::Thumbnails,
    index: Index,
    filter: Filter,
    previous: Option<Filter>,
    results: Vec<usize>,
    reveal: bool,
    list_focus: Option<egui::Id>,
    pub marked: BTreeSet<String>,
    eligible: BTreeSet<String>,
    scope: BTreeSet<Source>,
    chosen: Option<String>,
    pub scan: Option<Scan>,
    pub scan_page: usize,
    scan_query: String,
    scan_previous: String,
    scan_matches: Vec<usize>,
    scan_count: usize,
    selected_total: u64,
    error: Option<String>,
}
impl Library {
    pub fn accept(&mut self, index: Index) {
        self.previous = None;
        self.index = index;
        self.reveal |= self.chosen.is_none();
        self.scan_count = usize::MAX;
    }
    pub fn invalidate_thumbnail(&mut self, r: &Record) {
        self.thumbnails.forget(&r.id);
    }
    pub fn scanned(&mut self, report: Scan) {
        self.scan = Some(report);
        self.scan_page = 0;
        self.scan_query.clear();
        self.scan_count = usize::MAX;
        self.scan_matches.clear();
    }
    pub fn publish(&mut self, stream: &mpsc::Receiver<Update>) {
        let mut changed = false;
        for u in stream.try_iter() {
            match u {
                Update::Initial(index) => self.accept(index),
                Update::Saved(r, availability) if self.index.target == r.target => {
                    let i = &mut self.index;
                    if i.items.iter().any(|x| x.id == r.id) {
                        continue;
                    }
                    i.items.push(*r);
                    i.availability.push(availability);
                    i.missing.push(availability == Presence::Missing);
                    changed = true;
                }
                _ => {}
            }
        }
        if changed {
            self.index.shown = gallery(self.index.items.clone())
                .into_iter()
                .map(|r| r.id)
                .collect();
            self.previous = None;
        }
    }
    pub fn filter_source(&mut self, src: Source) {
        self.filter = Filter {
            src: Some(src),
            ..Default::default()
        };
        self.chosen = None;
        self.reveal = true;
        self.marked.clear();
        self.previous = None;
    }
    pub fn wechat_cards(&mut self) {
        self.filter_source(Source::Wechat);
        self.filter.media = Some(Media::Document);
    }
    pub fn filter_cards(&mut self, status: Option<CardFilter>) {
        self.wechat_cards();
        self.filter.all = true;
        self.filter.card = status;
    }
    pub fn update_card_filter(&mut self) {
        self.previous = None;
    }
    fn filter(&mut self, policy: &Policy, cards: Option<&WeChatIndex>) {
        if self.previous.as_ref() == Some(&self.filter) && self.scope == policy.sources {
            return;
        }
        if let Some(old) = &self.previous {
            self.reveal = true;
            let mut prior = old.clone();
            prior.sort = self.filter.sort;
            if prior != self.filter {
                self.marked.clear();
                self.chosen = None;
            }
        }
        let f = &self.filter;
        self.previous = Some(f.clone());
        self.error = None;
        let range = if f.dates {
            match days(&f.from, &f.to) {
                Ok(range) => range,
                Err(e) => {
                    self.error = Some(e.to_string());
                    self.results.clear();
                    self.selected_total = 0;
                    self.marked.clear();
                    self.chosen = None;
                    return;
                }
            }
        } else {
            (None, None)
        };
        let search = Search::new(&f.query);
        let mut found: Vec<_> = self
            .index
            .items
            .iter()
            .enumerate()
            .filter_map(|(i, r)| {
                if (!f.all && !self.index.shown.contains(&r.id))
                    || f.src.is_some_and(|s| s != r.source)
                    || f.media.is_some_and(|m| r.media() != m)
                    || f.only_missing && !self.index.missing[i]
                    || f.card.is_some_and(|filter| {
                        !cards.is_some_and(|index| {
                            index
                                .status(r)
                                .is_some_and(|status| filter.accepts(status, index, r))
                        })
                    })
                {
                    return None;
                }
                if f.dates {
                    let day = chrono::DateTime::from_timestamp(r.stamp.mtime, 0)?
                        .with_timezone(&chrono::Local)
                        .date_naive();
                    if range.0.is_some_and(|start| day < start)
                        || range.1.is_some_and(|end| day > end)
                    {
                        return None;
                    }
                }
                Some((search.rank(r)?, i))
            })
            .collect();
        let items = &self.index.items;
        found.sort_by(|(a, i), (b, j)| {
            let (x, y) = (&items[*i], &items[*j]);
            b.cmp(a).then_with(|| match f.sort {
                Sort::Recent => y.stamp.mtime.cmp(&x.stamp.mtime),
                Sort::Size => y.bytes.cmp(&x.bytes),
                Sort::Archived => y.archived.total_cmp(&x.archived),
                Sort::Name => x.title().cmp(y.title()),
            })
        });
        self.results = found.into_iter().map(|(_, i)| i).collect();
        self.selected_total = self
            .results
            .iter()
            .fold(0u64, |n, &i| n.saturating_add(items[i].bytes));
        self.scope = policy.sources.clone();
        self.eligible = self
            .results
            .iter()
            .filter(|&&i| self.index.can_release(policy, i))
            .map(|&i| items[i].id.clone())
            .collect();
        self.marked.retain(|id| self.eligible.contains(id));
        if !self
            .results
            .iter()
            .any(|&i| Some(&items[i].id) == self.chosen.as_ref())
        {
            self.chosen = self.results.first().map(|&i| items[i].id.clone());
            self.reveal = true;
        }
    }
}
type Range = (Option<chrono::NaiveDate>, Option<chrono::NaiveDate>);
fn days(a: &str, b: &str) -> Result<Range> {
    let parse = |v: &str| -> Result<_> {
        if v.trim().is_empty() {
            Ok(None)
        } else {
            Ok(Some(
                chrono::NaiveDate::parse_from_str(v.trim(), "%Y-%m-%d")
                    .context("日期请按年-月-日填写，例如 2026-06-01")?,
            ))
        }
    };
    let first = parse(a)?;
    let last = parse(b)?;
    ensure!(
        !matches!((first,last),(Some(x),Some(y)) if x>y),
        "起始日期应早于或等于结束日期"
    );
    Ok((first, last))
}
fn paginate(ui: &mut Ui, n: usize, current: &mut usize) {
    let pages = n.div_ceil(PAGE).max(1);
    *current = (*current).min(pages - 1);
    ui.horizontal(|ui| {
        if ui
            .add_enabled(*current > 0, egui::Button::new("上一页"))
            .clicked()
        {
            *current -= 1
        }
        ui.label(caption(format!("{} / {pages}", *current + 1)));
        if ui
            .add_enabled(*current + 1 < pages, egui::Button::new("下一页"))
            .clicked()
        {
            *current += 1
        }
    });
}
impl Desktop {
    pub(super) fn show_scan(&mut self, ui: &mut Ui) {
        let l = &mut self.library;
        let Some(scan) = &l.scan else { return };
        full(ui, |ui| {
            let bytes = scan
                .candidates
                .iter()
                .fold(0u64, |n, c| n.saturating_add(c.stamp.size));
            let reclaim = scan
                .candidates
                .iter()
                .filter(|c| {
                    plugin(c.source).release_supported() && c.stamp.links == c.paths.len() as u64
                })
                .fold(0u64, |n, c| {
                    n.saturating_add(c.stamp.blocks.saturating_mul(512))
                });
            row(
                ui,
                &format!(
                    "上次扫描   ·   {} 项，{}",
                    scan.candidates.len(),
                    human(bytes)
                ),
                &format!(
                    "已检查 {} 项。若备份与释放前的复核都通过，聊天附件预计可释放 {}。",
                    scan.checked,
                    human(reclaim)
                ),
            );
            if !scan.issues.is_empty() {
                note(
                    ui,
                    true,
                    scan.issues
                        .iter()
                        .take(5)
                        .cloned()
                        .collect::<Vec<_>>()
                        .join("\n"),
                );
            }
            if scan.candidates.is_empty() {
                ui.label(caption(
                    "没有符合条件的文件。请核对来源目录、天数、文件大小和类型。",
                ));
                return;
            }
            ui.horizontal(|ui| {
                let q = ui.add(
                    TextEdit::singleline(&mut l.scan_query)
                        .hint_text("搜索候选文件")
                        .desired_width(285.),
                );
                if ui.is_enabled()
                    && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::F))
                {
                    q.request_focus();
                }
                if !l.scan_query.is_empty() && ui.button("清空搜索").clicked() {
                    l.scan_query.clear();
                }
            });
            if l.scan_previous != l.scan_query || l.scan_count != scan.candidates.len() {
                let search = Search::new(&l.scan_query);
                let mut found = scan
                    .candidates
                    .iter()
                    .enumerate()
                    .filter_map(|(i, c)| Some((std::cmp::Reverse(search.candidate(c)?), i)))
                    .collect::<Vec<_>>();
                found.sort_unstable();
                l.scan_matches = found.into_iter().map(|(_, i)| i).collect();
                l.scan_previous = l.scan_query.clone();
                l.scan_count = scan.candidates.len();
                l.scan_page = 0;
            }
            if l.scan_matches.is_empty() {
                ui.label(caption("没有匹配的候选文件。请换个关键词或清空搜索。"));
            }
            for &i in l.scan_matches.iter().skip(l.scan_page * PAGE).take(PAGE) {
                let r = &scan.candidates[i];
                ui.horizontal(|ui| {
                    mark(ui, r.source, 28.);
                    ui.add_sized(
                        [ui.available_width() - 200., 27.],
                        Label::new(r.title()).truncate().halign(Align::Min),
                    )
                    .on_hover_text(r.paths.join("\n"));
                    ui.label(caption(format!(
                        "{}   ·   {}",
                        r.media().label(),
                        human(r.stamp.size)
                    )));
                });
            }
            if l.scan_matches.len() > PAGE {
                paginate(ui, l.scan_matches.len(), &mut l.scan_page);
            }
        });
    }
    pub(super) fn gallery(&mut self, ui: &mut Ui) {
        let dirty = self.dirty;
        let idle = !self.busy();
        ui.horizontal(|ui| {
            ui.label(title("归档文件").size(24.));
            if let Some(p) = self.selected() {
                let name = if p.backend.direct() {
                    "同步网盘清单"
                } else {
                    "同步清单"
                };
                right(ui, |ui| {
                    if ui
                        .add_enabled(idle, primary(name))
                        .on_hover_text("只补回缺少的记录，不还原文件")
                        .clicked()
                    {
                        self.operation(OperationKind::Sync);
                    }
                    if ui
                        .add_enabled(idle, egui::Button::new("刷新本机"))
                        .on_hover_text("重新检查本机清单和文件状态，不连接服务器")
                        .clicked()
                    {
                        self.dirty = true;
                    }
                });
            }
        });
        if !self.choose_location(ui) {
            return;
        }
        let Some(p) = self.selected().cloned() else {
            return;
        };
        if self.library.index.target != p.target {
            full(ui, |ui| {
                if !idle || dirty {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("正在读取本机清单…");
                    });
                } else {
                    row(
                        ui,
                        "本机清单未加载",
                        "上次读取已停止或遇到错误。请重新读取，或在活动记录中查看原因。",
                    );
                    ui.horizontal(|ui| {
                        if ui.add(primary("重新读取")).clicked() {
                            self.dirty = true;
                        }
                        if ui.button("查看活动记录").clicked() {
                            self.navigate(Page::History);
                        }
                    });
                }
            });
            return;
        }
        if self.library.index.bad > 0 {
            note(
                ui,
                true,
                format!(
                    "{} 份异常清单未参与显示。连接原归档后可尝试同步清单修复，异常记录会保留。",
                    self.library.index.bad
                ),
            );
        }
        for row in self.library.index.pending.clone() {
            ui.horizontal(|ui| {
                ui.colored_label(WARN, "释放中断");
                if ui
                    .add_enabled(!self.busy(), egui::Button::new("安全恢复"))
                    .clicked()
                {
                    self.operation(OperationKind::Recover(row.id.clone()));
                }
                ui.add(Label::new(row.name()).truncate());
            });
        }
        let mut first = false;
        let mut clear_expired = false;
        let l = &mut self.library;
        ui.horizontal(|ui| {
            let search = ui.add(
                TextEdit::singleline(&mut l.filter.query)
                    .hint_text("⌘F　搜索名称、路径、拼音、日期或会话")
                    .desired_width((ui.available_width() - 248.).max(170.))
                    .margin(Margin::symmetric(12, 8)),
            );
            if self.dialog.is_none()
                && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::F))
            {
                search.request_focus();
            }
            first = search.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            ui.checkbox(&mut l.filter.only_missing, "本机缺失");
            ui.checkbox(&mut l.filter.all, "全部版本");
            if ui.button("重置").clicked() {
                l.filter = Filter::default();
            }
        });
        ui.horizontal_wrapped(|ui| {
            egui::ComboBox::from_id_salt("apps")
                .width(124.)
                .selected_text(l.filter.src.map_or("所有应用", Source::label))
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut l.filter.src, None, "所有应用");
                    for src in Source::ALL {
                        ui.selectable_value(&mut l.filter.src, Some(src), src.label());
                    }
                });
            egui::ComboBox::from_id_salt("kinds")
                .selected_text(l.filter.media.map_or("所有类型", Media::label))
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut l.filter.media, None, "所有类型");
                    for m in Media::ALL {
                        ui.selectable_value(&mut l.filter.media, Some(m), m.label());
                    }
                });
            egui::ComboBox::from_id_salt("sort")
                .selected_text(l.filter.sort.label())
                .show_ui(ui, |ui| {
                    for x in [Sort::Recent, Sort::Size, Sort::Name, Sort::Archived] {
                        ui.selectable_value(&mut l.filter.sort, x, x.label());
                    }
                });
            ui.checkbox(&mut l.filter.dates, "修改日期");
            if ui
                .add_enabled(idle, egui::Button::new("清理到期预览"))
                .on_hover_text("只清理到期且未编辑的预览副本")
                .clicked()
                && idle
            {
                clear_expired = true;
            }
        });
        if l.filter.dates {
            ui.horizontal(|ui| {
                ui.add(
                    TextEdit::singleline(&mut l.filter.from)
                        .desired_width(125.)
                        .hint_text("YYYY-MM-DD"),
                );
                ui.label("至");
                ui.add(
                    TextEdit::singleline(&mut l.filter.to)
                        .desired_width(125.)
                        .hint_text("YYYY-MM-DD"),
                );
                ui.label(caption("按本机时区筛选，留空表示不限"));
            });
        }
        if clear_expired {
            self.operation(OperationKind::Trim);
            return;
        }
        let policy = self.settings.active_policy(&p);
        if l.filter.src != Some(Source::Wechat) || l.filter.media != Some(Media::Document) {
            l.filter.card = None;
        } else if let Some(filter) = l.filter.card {
            ui.horizontal_wrapped(|ui| {
                pill(ui, filter.label(), true);
                if ui.button("查看全部微信文档").clicked() {
                    l.filter.card = None;
                }
                if ui.button("返回微信取回").clicked() {
                    self.page = Page::WeChat;
                    self.top_next = true;
                }
            });
        }
        l.filter(&policy, self.cards.as_ref());
        if let Some(error) = &l.error {
            note(ui, true, error);
            return;
        }
        if l.results.is_empty() {
            let empty = l.index.items.is_empty();
            let wechat = l.filter.src == Some(Source::Wechat);
            let mut plan = false;
            full(ui, |ui| {
                if empty {
                    row(
                        ui,
                        "还没有归档文件",
                        "可以先扫描本机。已在其他 Mac 上备份过，请点右上角同步清单。",
                    );
                } else {
                    row(
                        ui,
                        if wechat {
                            "没有匹配的微信文件"
                        } else {
                            "没有匹配的文件"
                        },
                        "试试文件名的一部分，或重置筛选条件。",
                    );
                }
                ui.horizontal_wrapped(|ui| {
                    if !empty && ui.button("清除筛选").clicked() {
                        l.filter = Filter::default();
                    }
                    if empty || wechat {
                        plan = ui.add(primary("查看备份计划")).clicked();
                    }
                });
            });
            if plan {
                self.navigate(Page::Plans);
            }
            return;
        }
        if first {
            l.chosen = Some(l.index.items[l.results[0]].id.clone());
            l.reveal = true;
        }
        let release = p.backend.direct() && l.index.bad == 0 && l.index.pending.is_empty();
        let mut show_release = false;
        let mut no_selection = false;
        if !release {
            l.marked.clear();
        }
        ui.horizontal_wrapped(|ui|{
            ui.label(caption(format!("{} 项   ·   {}",l.results.len(),human(l.selected_total))));
            if release{
                if l.marked.is_empty(){
                    if ui.add_enabled(idle,egui::Button::new("勾选可释放项")).on_hover_text("仅勾选当前筛选结果内、已加入计划且有本机原件的聊天附件。真正释放前还要逐份验算。").clicked(){
                        l.marked=l.eligible.clone();
                        if l.marked.is_empty(){no_selection=true;}
                    }
                    ui.label(caption("勾选框仅用于释放本机原件"));
                }else{
                    if ui.button("清除勾选").clicked(){l.marked.clear();}
                    if !l.marked.is_empty() && ui.add_enabled(idle,danger(&format!("检查并释放 {} 项…",l.marked.len()))).clicked(){show_release=true;}
                    ui.label(caption("修改筛选会清空勾选"));
                }
            }else if !p.backend.direct(){
                ui.label(caption("只有直连网盘并重新校验后，才可释放本机原件"));
            }
        });
        if show_release {
            let items = l
                .results
                .iter()
                .filter(|&&i| {
                    l.marked.contains(&l.index.items[i].id) && l.index.can_release(&policy, i)
                })
                .map(|&i| l.index.items[i].clone())
                .collect();
            self.dialog = Some(Dialog::Release {
                items,
                external: None,
                agree: false,
            });
        }
        l.thumbnails.option(ui);
        self.file_rows(ui, &p, release);
        if no_selection {
            self.report(false,"没有可释放的附件。请检查本机是否有原件，以及对应应用是否已启用并加入此位置的备份计划。");
        }
    }
}
impl Index {
    fn can_release(&self, policy: &Policy, i: usize) -> bool {
        let row = &self.items[i];
        eligible(policy, row.source, self.availability[i], self.missing[i])
    }
}
fn eligible(policy: &Policy, src: Source, presence: Presence, missing: bool) -> bool {
    !missing
        && policy.sources.contains(&src)
        && plugin(src).release_supported()
        && matches!(
            presence,
            Presence::Original | Presence::Restored | Presence::Changed
        )
}
impl Desktop {
    fn file_rows(&mut self, ui: &mut Ui, p: &Profile, release: bool) {
        const HEIGHT: f32 = 52.;
        const GAP: f32 = 5.;
        let mut request = None;
        let mut trim = None;
        let busy = self.busy();
        let can_preview = self.can_preview() && self.dialog.is_none();
        let l = &mut self.library;
        let mut visible = vec![];
        let h =
            (ui.clip_rect().height() - (ui.next_widget_position().y - ui.max_rect().top()) - 14.)
                .max(246.);
        let focus = ui.memory(|mem| mem.focused());
        let keyboard =
            self.dialog.is_none() && ui.is_enabled() && (focus.is_none() || focus == l.list_focus);
        let pos = l
            .results
            .iter()
            .position(|&i| Some(&l.index.items[i].id) == l.chosen.as_ref())
            .unwrap_or(0);
        let mut selected = pos;
        if keyboard {
            let jump = (h / (HEIGHT + GAP)).floor().max(1.) as usize;
            let end = l.results.len() - 1;
            ui.input_mut(|i| {
                use egui::Key::*;
                for (key, target) in [
                    (ArrowDown, (pos + 1).min(end)),
                    (ArrowUp, pos.saturating_sub(1)),
                    (PageUp, pos.saturating_sub(jump)),
                    (PageDown, (pos + jump).min(end)),
                    (Home, 0),
                    (End, end),
                ] {
                    if i.consume_key(egui::Modifiers::NONE, key) {
                        selected = target;
                        l.reveal = true;
                        break;
                    }
                }
                if can_preview && i.consume_key(egui::Modifiers::NONE, Space) {
                    request = Some(OperationKind::Preview(
                        l.index.items[l.results[selected]].clone(),
                    ));
                }
            });
        }
        if pos != selected {
            l.chosen = Some(l.index.items[l.results[selected]].id.clone());
        }
        ui.columns(2, |columns| {
            let list = &mut columns[0];
            list.spacing_mut().item_spacing.y = GAP;
            let mut scroll = ScrollArea::vertical()
                .id_salt(("records", &p.target))
                .max_height(h)
                .auto_shrink([false, false]);
            if std::mem::take(&mut l.reveal) {
                let offset = (selected as f32 * (HEIGHT + GAP) - (h - HEIGHT) * 0.5).max(0.);
                scroll = scroll.vertical_scroll_offset(offset);
            }
            scroll.show_rows(list, HEIGHT, l.results.len(), |ui, range| {
                for row in range {
                    let i = l.results[row];
                    let r = &l.index.items[i];
                    let active = selected == row;
                    let on = l.marked.contains(&r.id);
                    ui.push_id(&r.id, |ui| {
                        let w = ui.available_width();
                        let (rect, _) =
                            ui.allocate_exact_size(vec2(w, HEIGHT), egui::Sense::hover());
                        let check = release && l.eligible.contains(&r.id);
                        let mut hit = rect;
                        if check {
                            hit.min.x += 39.;
                        }
                        let area = ui
                            .interact(hit, ui.id().with("record"), egui::Sense::click())
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .on_hover_text(format!(
                                "{}\n{}\n双击预览",
                                r.title(),
                                r.paths.join("\n")
                            ));
                        area.widget_info(|| {
                            egui::WidgetInfo::selected(
                                egui::WidgetType::SelectableLabel,
                                ui.is_enabled(),
                                active,
                                r.title(),
                            )
                        });
                        let stroke = if active || area.has_focus() {
                            BRIGHT
                        } else {
                            EDGE
                        };
                        ui.painter().rect_filled(
                            rect,
                            9.,
                            if active {
                                MINT
                            } else if area.hovered() {
                                RAIL
                            } else {
                                WHITE
                            },
                        );
                        ui.painter().rect_stroke(
                            rect,
                            9.,
                            egui::Stroke::new(1., stroke),
                            egui::StrokeKind::Inside,
                        );
                        if area.has_focus() {
                            l.list_focus = Some(area.id);
                        }
                        if area.clicked() {
                            selected = row;
                            l.chosen = Some(r.id.clone());
                            l.list_focus = Some(area.id);
                        }
                        if area.double_clicked() && can_preview {
                            request = Some(OperationKind::Preview(r.clone()));
                        }
                        let inside = rect.shrink2(vec2(9., 4.));
                        let mut entry = ui.new_child(
                            egui::UiBuilder::new()
                                .max_rect(inside)
                                .layout(egui::Layout::left_to_right(Align::Center)),
                        );
                        entry.spacing_mut().item_spacing.x = 7.;
                        if check {
                            let mut checked = on;
                            let response = entry
                                .add_enabled(!busy, egui::Checkbox::without_text(&mut checked))
                                .on_hover_text("勾选以检查并释放本机原件");
                            response.widget_info(|| {
                                egui::WidgetInfo::selected(
                                    egui::WidgetType::Checkbox,
                                    !busy && entry.is_enabled(),
                                    checked,
                                    format!("勾选 {}", r.title()),
                                )
                            });
                            if response.changed() {
                                if checked {
                                    l.marked.insert(r.id.clone());
                                } else {
                                    l.marked.remove(&r.id);
                                }
                            }
                        }
                        if entry.is_rect_visible(rect)
                            && preview::supported_picture(r)
                            && r.bytes <= 512 * 1024 * 1024
                        {
                            visible.push(i);
                        }
                        l.thumbnails.draw(&mut entry, r);
                        let mut names = entry.new_child(
                            egui::UiBuilder::new()
                                .max_rect(entry.available_rect_before_wrap().shrink2(vec2(0., 3.)))
                                .layout(egui::Layout::top_down(Align::Min)),
                        );
                        names.spacing_mut().item_spacing.y = 3.;
                        names.add(
                            Label::new(RichText::new(file_title(r)).size(14.5).color(if active {
                                LEAF
                            } else {
                                INK
                            }))
                            .selectable(false)
                            .truncate(),
                        );
                        let presence = l.index.availability[i];
                        names.add(
                            Label::new(
                                caption(format!(
                                    "{}  ·  {}  ·  {}{}",
                                    date(r.stamp.mtime).split(' ').next().unwrap_or(""),
                                    human(r.bytes),
                                    presence.label(),
                                    if self.cards.as_ref().is_some_and(|idx| idx.historical_match(r)) {"  ·  历史匹配"} else {""}
                                ))
                                .size(12.5),
                            )
                            .selectable(false)
                            .truncate(),
                        );
                    });
                }
            });
            let side = &mut columns[1];
            let i = l.results[selected];
            let r = &l.index.items[i];
            ScrollArea::vertical()
                .max_height(h)
                .auto_shrink([false, true])
                .id_salt(("inspector", &r.id))
                .show(side, |side| {
                    full(side, |ui| {
                        ui.horizontal(|ui| {
                            mark(ui, r.source, 32.);
                            ui.label(title(r.source.label()));
                            pill(ui, r.media().label(), false);
                            right(ui, |ui| {
                                ui.label(caption(format!(
                                    "{} / {}",
                                    selected + 1,
                                    l.results.len()
                                )));
                            });
                        });
                        ui.add(Label::new(title(r.title()).size(15.)).wrap());
                        let presence = l.index.availability[i];
                        ui.horizontal_wrapped(|ui| {
                            ui.label(caption(human(r.bytes)));
                            let tone = match presence {
                                Presence::Original | Presence::Restored => LEAF,
                                Presence::Missing => SOFT,
                                _ => WARN,
                            };
                            status(ui, presence.label(), tone);
                        });
                        ui.horizontal_wrapped(|ui| {
                            let tip = "下载到临时目录并校验，也可以按空格键";
                            if ui
                                .add_enabled(can_preview, primary("预览"))
                                .on_hover_text(tip)
                                .clicked()
                            {
                                request = Some(OperationKind::Preview(r.clone()));
                            }
                            if ui
                                .add_enabled(!busy, egui::Button::new("放回原位"))
                                .on_hover_text("核对内容后恢复到原路径，保留已有的不同文件")
                                .clicked()
                            {
                                request = Some(OperationKind::Restore(r.clone(), None));
                            }
                            if ui
                                .add_enabled(!busy, egui::Button::new("另存为…"))
                                .clicked()
                                && let Some(folder) = rfd::FileDialog::new()
                                    .set_title("选择导出文件夹，已有同名文件将保留")
                                    .pick_folder()
                            {
                                request = Some(OperationKind::Restore(r.clone(), Some(folder)));
                            }
                            if ui
                                .add_enabled(
                                    !busy,
                                    egui::Button::new(if p.backend.direct() {
                                        "核对网盘"
                                    } else {
                                        "核对归档"
                                    }),
                                )
                                .on_hover_text("读取整份归档，核对长度和 SHA-256")
                                .clicked()
                            {
                                request = Some(OperationKind::Verify(r.clone()));
                            }
                            if ui
                                .add_enabled(!busy, egui::Button::new("清理预览"))
                                .on_hover_text("只移除这份文件未编辑的预览副本")
                                .clicked()
                            {
                                trim = Some(r.clone());
                            }
                        });
                        if let Some(status) = self.cards.as_ref().and_then(|index| index.status(r))
                        {
                            ui.label(caption(format!("微信取回  ·  {}", status.label())));
                            if matches!(status,CardStatus::Missing|CardStatus::Present)
                                && recall_action(r.name())==Some(RecallAction::Preview) {
                                ui.label(caption("点微信原卡片可自动取回并预览。不会自动解压、挂载或启动 Word。"));
                            }
                            if self.cards.as_ref().is_some_and(|idx|idx.historical_match(r)) {
                                ui.label(caption("历史匹配  ·  两次搜索一致，未核验本机原件。原消息若已删除，仍有同名误配的可能。"));
                                if self.cards.as_ref().is_some_and(|idx| idx.displayed_size_read_visually(r)){
                                    ui.label(caption("文件大小来自两次独立的卡片画面识别。"));
                                }
                            }
                            if let Some(minute) = self
                                .cards
                                .as_ref()
                                .and_then(|index| index.displayed_minute(r))
                            {
                                ui.label(caption(format!(
                                    "卡片时间  {}",
                                    date(minute.saturating_mul(60))
                                )));
                            }
                        }
                        if r.source.session() {
                            ui.label(caption("恢复前请先结束正在写入的会话。应用索引保持原状。"));
                        }
                        if r.name().ends_with(".dat") {
                            ui.label(caption("微信专用图片请放回原位后在微信里查看。"));
                        }
                        if presence == Presence::Changed {
                            ui.label(caption(
                                "文件信息有变化，放回前将校验内容，保留不同的本机原件。",
                            ));
                        }
                        ui.separator();
                        ui.label(caption(format!(
                            "修改于  {}\n归档于  {}",
                            date(r.stamp.mtime),
                            date((r.archived as i64).saturating_add(APPLE_EPOCH))
                        )));
                        ui.collapsing("原始路径与校验信息", |ui| {
                            for path in &r.paths {
                                ui.add(Label::new(caption(path)).wrap());
                            }
                            if let Some(m) = &r.migration {
                                for path in &m.paths {
                                    ui.add(Label::new(caption(path)).wrap());
                                }
                            }
                            if let Some(s) = &r.session {
                                ui.add(Label::new(&s.id).wrap());
                                if let Some(project) = &s.project {
                                    ui.add(Label::new(caption(project)).wrap());
                                }
                            }
                            ui.label(caption("SHA-256"));
                            ui.add(
                                Label::new(RichText::new(&r.sha256).monospace().size(12.)).wrap(),
                            );
                            ui.horizontal_wrapped(|ui| {
                                let mut copied = false;
                                if ui.button("复制原相对路径").clicked() {
                                    ui.ctx().copy_text(r.paths.join("\n"));
                                    copied = true;
                                }
                                if ui.button("复制 SHA-256").clicked() {
                                    ui.ctx().copy_text(r.sha256.clone());
                                    copied = true;
                                }
                                if ui.button("复制记录 ID").clicked() {
                                    ui.ctx().copy_text(r.id.clone());
                                    copied = true;
                                }
                                if copied {
                                    self.copied_at = Some(Instant::now());
                                }
                            });
                        });
                    });
                    side.label(caption("↑ ↓ 选择文件    空格或双击预览    ⌘F 搜索"));
                });
        });
        if let Some(r) = l.thumbnails.next(
            ui.ctx(),
            visible.iter().map(|&i| &l.index.items[i]),
            can_preview && request.is_none() && trim.is_none(),
        ) {
            let row = r.clone();
            l.thumbnails.start(
                ui.ctx().clone(),
                self.state.clone(),
                self.settings.clone(),
                p.clone(),
                self.transient.get(&p.target).cloned(),
                row,
            );
        }
        if let Some(r) = trim {
            self.start("检查预览副本", false, move |state, _, _| {
                Ok(Outcome::Message(
                    if state.remove_preview(&r)? {
                        "预览已清理"
                    } else {
                        "没有缓存副本"
                    }
                    .into(),
                ))
            });
        }
        if let Some(op) = request {
            self.operation(op);
        }
    }
    pub(super) fn confirm_release(
        &mut self,
        ui: &mut Ui,
        items: &[Record],
        external: &mut Option<PathBuf>,
        agree: &mut bool,
    ) -> bool {
        let Some(p) = self.selected() else {
            return true;
        };
        ui.label(title("核对要释放的本机原件"));
        let bytes = items.iter().fold(0u64, |n, r| n.saturating_add(r.bytes));
        ui.label(format!(
            "{}    ·    {} 项    ·    合计 {}",
            p.label,
            items.len(),
            human(bytes)
        ));
        ui.label(caption("请完全退出对应应用。Modleaf 会核对所有本机链接，并从服务器读回每份文件校验 SHA-256。校验失败或文件变化时会跳过。"));
        let manual = items
            .iter()
            .filter(|r| {
                r.source == Source::Wechat
                    && !self.cards.as_ref().is_some_and(|index| {
                        index.status(r) == Some(CardStatus::Present) && !index.historical_match(r)
                    })
            })
            .count();
        if manual > 0 {
            ui.colored_label(
                WARN,
                format!("有 {manual} 份微信文件缺少原件与卡片的核验记录。释放后可能需要在「归档文件」中手动取回。"),
            );
        }
        ScrollArea::vertical().max_height(165.).show(ui, |ui| {
            for r in items {
                ui.label(format!(
                    "{}   ·   {}   ·   {}",
                    r.source.label(),
                    r.name(),
                    human(r.bytes)
                ));
                for path in &r.paths {
                    ui.label(caption(path));
                }
            }
        });
        if items.iter().all(|r| r.source == Source::Whatsapp) {
            browse(ui, "可选外接盘", external, false);
            ui.label(caption(
                "选择后将额外保存一份独立副本。外接盘校验失败时保留原件。",
            ));
        }
        note(
            ui,
            true,
            "这会删除所选文件的本机原件与相关硬链接。请确认服务器有独立、持久的存储，本机回环地址或同步盘不保证存在第二份物理副本。",
        );
        ui.checkbox(agree, "已核对文件和独立存储，允许通过验证后删除原件");
        ui.horizontal(|ui| {
            if ui.button("取消").clicked() {
                return true;
            }
            if ui
                .add_enabled(
                    *agree && !items.is_empty() && !self.busy(),
                    danger("验证并释放本机原件"),
                )
                .clicked()
            {
                self.operation(OperationKind::Release(items.to_vec(), external.clone()));
                return true;
            }
            false
        })
        .inner
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn release_selection_excludes_missing_and_unmanaged_files() {
        let mut policy = Policy::default();
        let src = Source::Wechat;
        assert!(!eligible(&policy, src, Presence::Original, false));
        policy.sources.insert(src);
        assert!(eligible(&policy, src, Presence::Original, false));
        assert!(eligible(&policy, src, Presence::Restored, false));
        assert!(!eligible(&policy, src, Presence::Changed, true));
        assert!(!eligible(&policy, src, Presence::Inaccessible, false));
        assert!(!eligible(&policy, src, Presence::Missing, false));
        policy.sources.insert(Source::Outlook);
        assert!(!eligible(
            &policy,
            Source::Outlook,
            Presence::Original,
            false
        ));
    }
    #[test]
    fn date_filter_allows_open_bounds_but_not_reversed_or_invalid_dates() {
        assert!(days("", "2026-09-10").unwrap().0.is_none());
        assert!(days("2026-09-10", "").unwrap().1.is_none());
        assert!(days("2026-09-10", "2026-09-10").is_ok());
        assert!(days("2026-09-10", "2026-09-09").is_err());
        assert!(days("2026-02-30", "").is_err());
    }
}
