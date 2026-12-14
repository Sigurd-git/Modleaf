use super::*;

const PAGE: usize = 9;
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
    page: usize,
    pub marked: BTreeSet<String>,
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
        self.marked
            .retain(|id| self.index.items.iter().any(|r| &r.id == id));
        self.scan_count = usize::MAX;
    }
    pub fn invalidate_thumbnail(&mut self, r: &Record) {
        self.thumbnails.forget(&r.id);
    }
    pub fn scanned(&mut self, report: Scan) {
        self.scan = Some(report);
        self.scan_page = 0;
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
        self.marked.clear();
        self.previous = None;
    }
    fn filter(&mut self) {
        if self.previous.as_ref() == Some(&self.filter) {
            return;
        }
        let changed = self.previous.is_some();
        if changed {
            self.page = 0;
            self.marked.clear();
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
        self.page = self.page.min(self.results.len().saturating_sub(1) / PAGE);
        if !self
            .results
            .iter()
            .any(|&i| Some(&items[i].id) == self.chosen.as_ref())
        {
            self.chosen = None;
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
            ui.add(
                TextEdit::singleline(&mut l.scan_query)
                    .hint_text("搜索候选文件")
                    .desired_width(285.),
            );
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
        ui.horizontal(|ui| {
            ui.label(RichText::new("归档文件").size(27.).strong());
            right(ui, |ui| {
                if ui
                    .add_enabled(
                        !self.busy() && self.selected().is_some(),
                        egui::Button::new("同步网盘清单"),
                    )
                    .on_hover_text("只补回缺少的记录，不还原文件")
                    .clicked()
                {
                    self.operation(OperationKind::Sync);
                }
                if ui
                    .add_enabled(
                        !self.busy() && self.selected().is_some(),
                        egui::Button::new("刷新本机"),
                    )
                    .clicked()
                {
                    self.dirty = true;
                }
            });
        });
        if !self.choose_location(ui) {
            return;
        }
        let Some(p) = self.selected().cloned() else {
            return;
        };
        if self.library.index.target != p.target {
            ui.label(caption("本机清单尚未加载。"));
            return;
        }
        if self.library.index.bad > 0 {
            note(
                ui,
                true,
                format!(
                    "{} 份异常清单已隔离显示。同步网盘清单可尝试修复，原有字节会保留。",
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
        let l = &mut self.library;
        ui.horizontal(|ui| {
            let search = ui.add(
                TextEdit::singleline(&mut l.filter.query)
                    .hint_text("搜索名称、路径、拼音、日期或会话关键词")
                    .desired_width((ui.available_width() - 248.).max(170.))
                    .margin(Margin::symmetric(12, 8)),
            );
            if ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::F)) {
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
        l.filter();
        if let Some(error) = &l.error {
            note(ui, true, error);
            return;
        }
        if l.results.is_empty() {
            full(ui, |ui| {
                if l.index.items.is_empty() {
                    row(
                        ui,
                        "还没有归档文件",
                        "可以先在「备份计划」里扫描。已在其他 Mac 上备份过，请同步网盘清单。",
                    );
                } else {
                    row(ui, "没有匹配的文件", "试试文件名的一部分，或重置筛选条件。");
                }
            });
            return;
        }
        if first {
            l.chosen = Some(l.index.items[l.results[0]].id.clone());
            l.page = 0;
        }
        ui.horizontal(|ui| {
            ui.label(caption(format!(
                "{} 项   ·   {}   ·   已勾选 {}",
                l.results.len(),
                human(l.selected_total),
                l.marked.len()
            )));
            right(ui, |ui| {
                if ui.button("清除勾选").clicked() {
                    l.marked.clear();
                }
                if ui.button("勾选符合释放条件的结果").clicked() {
                    l.marked = l
                        .results
                        .iter()
                        .map(|&i| (&l.index.items[i], l.index.availability[i]))
                        .filter(|(r, s)| {
                            matches!(
                                s,
                                Presence::Original | Presence::Restored | Presence::Changed
                            ) && plugin(r.source).release_supported()
                        })
                        .map(|(r, _)| r.id.clone())
                        .collect();
                }
            });
        });
        l.thumbnails.option(ui);
        self.file_rows(ui, &p);
    }
}

impl Desktop {
    fn file_rows(&mut self, ui: &mut Ui, p: &Profile) {
        let mut request = None;
        let mut bind = None;
        let mut trim = None;
        let busy = self.busy();
        let can_preview = self.can_preview() && self.dialog.is_none();
        let l = &mut self.library;
        let start = l.page * PAGE;
        let mut visible = vec![];
        ui.columns(2,|columns|{
            let list=&mut columns[0];
            list.spacing_mut().item_spacing.y=3.;
            for &i in l.results.iter().skip(start).take(PAGE){
                let r=&l.index.items[i];
                let active=l.chosen.as_ref()==Some(&r.id);
                let on=l.marked.contains(&r.id);
                list.push_id(&r.id,|ui|{
                    Frame::new().fill(if active{MINT}else{WHITE}).stroke(egui::Stroke::new(1.,if active{BRIGHT}else{EDGE})).corner_radius(8).inner_margin(Margin::symmetric(8,6)).show(ui,|ui|{
                        ui.set_min_width(ui.available_width());
                        ui.horizontal(|ui|{
                            let mut checked=on;
                            if ui.add_enabled(plugin(r.source).release_supported(),egui::Checkbox::without_text(&mut checked)).changed(){
                                if checked{l.marked.insert(r.id.clone());}else{l.marked.remove(&r.id);}
                            }
                            if ui.is_rect_visible(egui::Rect::from_min_size(ui.next_widget_position(),vec2(30.,30.)))&&preview::supported_picture(r)&&r.bytes<=512*1024*1024{
                                visible.push(i);
                            }
                            l.thumbnails.draw(ui,r);
                            let names=ui.vertical(|ui|{
                                ui.spacing_mut().item_spacing.y=2.;
                                ui.add(Label::new(RichText::new(file_title(r)).strong().size(14.)).truncate());
                                ui.add(Label::new(caption(format!("{}  ·  {}  ·  {}",date(r.stamp.mtime).split(' ').next().unwrap_or(""),human(r.bytes),l.index.availability[i].label()))).truncate());
                            });
                            let area=ui.interact(names.response.rect,ui.id().with("record"),egui::Sense::click()).on_hover_text(r.title()).on_hover_cursor(egui::CursorIcon::PointingHand);
                            area.widget_info(||egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel,true,active,r.title()));
                            if area.clicked(){l.chosen=Some(r.id.clone());}
                            if area.double_clicked()&&can_preview{request=Some(OperationKind::Preview(r.clone()));}
                        });
                    });
                });
            }
            list.add_space(5.);
            paginate(list,l.results.len(),&mut l.page);
            let side=&mut columns[1];
            if let Some(&i)=l.results.iter().find(|&&i|Some(&l.index.items[i].id)==l.chosen.as_ref()){
                let r=&l.index.items[i];
                full(side,|ui|{
                    ui.horizontal(|ui|{mark(ui,r.source,32.);ui.label(title(r.source.label()));pill(ui,r.media().label(),false);});
                    ui.add(Label::new(RichText::new(r.title()).size(16.).strong()).wrap());
                    ui.label(caption(format!("{}    ·    {}",human(r.bytes),l.index.availability[i].label())));
                    ui.label(caption(format!("修改于  {}\n归档于  {}",date(r.stamp.mtime),date((r.archived as i64).saturating_add(APPLE_EPOCH)))));
                    ui.collapsing("原始路径与校验信息",|ui|{
                        for path in &r.paths{ui.label(caption(path));}
                        if let Some(m)=&r.migration{for path in &m.paths{ui.label(caption(path));}}
                        if let Some(s)=&r.session{ui.label(&s.id);if let Some(project)=&s.project{ui.label(caption(project));}}
                        ui.label(caption("SHA-256"));ui.add(Label::new(RichText::new(&r.sha256).monospace()).wrap());
                        ui.horizontal_wrapped(|ui|{
                            if ui.button("复制原相对路径").clicked(){ui.ctx().copy_text(r.paths.join("\n"));}
                            if ui.button("复制 SHA-256").clicked(){ui.ctx().copy_text(r.sha256.clone());}
                            if ui.button("复制记录 ID").clicked(){ui.ctx().copy_text(r.id.clone());}
                        });
                    });
                    ui.separator();
                    ui.horizontal_wrapped(|ui|{
                        if ui.add_enabled(can_preview,primary("预览")).on_hover_text("下载到临时目录并校验，也可以按空格键").clicked()||
                            can_preview&&!ui.ctx().wants_keyboard_input()&&ui.input_mut(|i|i.consume_key(egui::Modifiers::NONE,egui::Key::Space)){
                            request=Some(OperationKind::Preview(r.clone()));
                        }
                        if ui.add_enabled(!busy,egui::Button::new("放回原位")).clicked(){request=Some(OperationKind::Restore(r.clone(),None));}
                        if ui.add_enabled(!busy,egui::Button::new("另存为…")).clicked()&&let Some(folder)=rfd::FileDialog::new().set_title("选择导出文件夹，已有同名文件将保留").pick_folder(){
                            request=Some(OperationKind::Restore(r.clone(),Some(folder)));
                        }
                        if ui.add_enabled(!busy,egui::Button::new("核对网盘")).clicked(){request=Some(OperationKind::Verify(r.clone()));}
                        if ui.add_enabled(!busy,egui::Button::new("清理预览")).clicked(){trim=Some(r.clone());}
                        if r.source==Source::Wechat&&r.media()==Media::Document&&ui.add_enabled(!busy,egui::Button::new("关联微信原卡片…")).clicked(){bind=Some(r.clone());}
                    });
                    if r.source.session(){ui.label(caption("恢复前请先结束正在写入的会话。应用索引保持原状。"));}
                    if r.name().ends_with(".dat"){ui.label(caption("微信专用图片请放回原位后在微信里查看。"));}
                    if l.index.availability[i]==Presence::Changed{ui.label(caption("本机文件与清单的时间或文件标识不同。放回前将校验内容，保留不同的原件。"));}
                });
            }else{
                full(side,|ui|row(ui,"选择一份文件","点文件名检查原路径。按 ⌘F 搜索，回车选中第一项，空格预览。勾选框仅用于批量释放。"));
            }
            if !l.marked.is_empty(){
                full(side,|ui|{
                    let can=p.backend.direct()&&l.index.bad==0&&l.index.pending.is_empty();
                    if !can{note(ui,true,"需要直连服务器，并先处理异常清单和待恢复的操作。");}
                    if ui.add_enabled(can&&!busy,egui::Button::new(RichText::new(format!("检查并释放 {} 项…",l.marked.len())).color(WARN))).clicked(){
                        let items=l.index.items.iter().filter(|r|l.marked.contains(&r.id)).cloned().collect();
                        self.dialog=Some(Dialog::Release{items,external:None,agree:false});
                    }
                });
            }
            if side.add_enabled(!busy,egui::Button::new("清理到期预览")).clicked(){request=Some(OperationKind::Trim);}
        });
        if let Some(r) = l.thumbnails.next(
            ui.ctx(),
            visible.iter().map(|&i| &l.index.items[i]),
            can_preview && request.is_none() && bind.is_none() && trim.is_none(),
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
        if let Some(r) = bind {
            self.dialog = Some(Dialog::Binding(Pairing::new(r, &self.settings)));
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
