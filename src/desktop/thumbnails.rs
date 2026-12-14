//! Work on visible, verified preview files one at a time. Browsing the list
//! never initiates a download until the user opts in for the current view.
use super::*;

struct Pending {
    id: String,
    task: Task,
    rx: mpsc::Receiver<Option<egui::ColorImage>>,
}
impl Drop for Pending {
    fn drop(&mut self) {
        self.task.cancel();
    }
}

#[derive(Default)]
pub(super) struct Thumbnails {
    remote: bool,
    pending: Option<Pending>,
    images: VecDeque<(String, Option<egui::TextureHandle>)>,
}
impl Thumbnails {
    pub fn option(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            if ui
                .checkbox(&mut self.remote, "从归档载入可见缩略图")
                .changed()
            {
                self.images.retain(|(_, t)| t.is_some());
                if let Some(job) = &self.pending {
                    job.task.cancel()
                }
            }
            ui.label(caption(if self.remote {
                "逐份下载并校验不超过 64 MiB 的图片、视频和 PDF。离开本页后关闭。"
            } else {
                "当前只使用已校验的预览缓存。"
            }));
        });
    }
    pub fn pause(&mut self) {
        self.remote = false;
        if let Some(job) = &self.pending {
            job.task.cancel()
        }
    }
    pub fn forget(&mut self, id: &str) {
        self.images.retain(|(s, _)| s != id);
        if let Some(job) = &self.pending
            && job.id == id
        {
            job.task.cancel();
        }
    }
    pub fn draw(&self, ui: &mut Ui, row: &Record) {
        if let Some((_, Some(t))) = self.images.iter().find(|(s, _)| *s == row.id) {
            let size = t.size_vec2();
            let (rect, _) = ui.allocate_exact_size(vec2(30., 30.), egui::Sense::hover());
            let inside =
                egui::Rect::from_center_size(rect.center(), size * (30. / size.max_elem()));
            ui.painter().image(
                t.id(),
                inside,
                egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1., 1.)),
                WHITE,
            );
        } else {
            mark(ui, row.source, 30.)
        }
    }
    pub fn next<'a>(
        &mut self,
        ctx: &egui::Context,
        visible: impl Iterator<Item = &'a Record> + Clone,
        allow: bool,
    ) -> Option<&'a Record> {
        if let Some(job) = &self.pending {
            if !allow || !visible.clone().any(|r| r.id == job.id) {
                job.task.cancel()
            }
            let result = match job.rx.try_recv() {
                Ok(value) => value,
                Err(mpsc::TryRecvError::Disconnected) => None,
                Err(mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(150));
                    return None;
                }
            };
            if !job.task.cancelled() {
                let t = result
                    .map(|pic| ctx.load_texture("thumbnail", pic, egui::TextureOptions::LINEAR));
                self.images.push_front((job.id.clone(), t));
                self.images.truncate(100);
                ctx.request_repaint();
            }
            self.pending = None;
        }
        if !allow {
            return None;
        }
        visible
            .into_iter()
            .find(|r| !self.images.iter().any(|(id, _)| *id == r.id))
    }
    pub fn start(
        &mut self,
        ctx: egui::Context,
        state: State,
        s: Settings,
        p: Profile,
        secret: Option<Zeroizing<String>>,
        r: Record,
    ) {
        let remote = self.remote && r.bytes <= 64 * 1024 * 1024;
        let (tx, rx) = mpsc::sync_channel(1);
        let task = Task::default();
        self.pending = Some(Pending {
            id: r.id.clone(),
            task: task.clone(),
            rx,
        });
        let _ = std::thread::Builder::new()
            .name("modleaf-library-preview".into())
            .spawn(move || {
                let result = (|| -> Result<_> {
                    let path = match state.cached(&r)? {
                        Some(path) => path,
                        None => {
                            ensure!(remote && s == state.settings()?, "按需预览");
                            task.check()?;
                            let secret = match secret {
                                Some(k) => k,
                                None => crate::stored_secret(&s, &p)?,
                            };
                            state.connect(&p, &secret, &task)?.preview(&r)?
                        }
                    };
                    task.check()?;
                    preview::picture(&path, 128)
                })();
                let _ = tx.send(result.ok());
                ctx.request_repaint();
            });
    }
}
