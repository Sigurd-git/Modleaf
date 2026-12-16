use super::*;
use serde_json::Value;

const LIMIT: usize = 2 * 1024 * 1024;
struct Message {
    speaker: Option<bool>,
    value: String,
}
pub(super) struct Loaded {
    pub(super) row: Record,
    pub(super) path: PathBuf,
    lines: Vec<Message>,
    partial: bool,
    picture: Option<egui::ColorImage>,
    notice: String,
}
pub(super) struct Preview {
    data: Loaded,
    texture: Option<egui::TextureHandle>,
}

fn transcript(object: &Value, source: Source, partial: &mut bool) -> Option<Message> {
    if source == Source::Codex && object["type"] == "event_msg" {
        let body = &object["payload"];
        let user = match body["type"].as_str()? {
            "user_message" => true,
            "agent_message" => false,
            _ => return None,
        };
        return excerpt(body["message"].as_str()?, user, partial);
    }
    let body = match (source, object["type"].as_str()?) {
        (Source::Codex, "response_item")
            if matches!(object["payload"]["type"].as_str(), None | Some("message")) =>
        {
            &object["payload"]
        }
        (Source::Codex, "message") => object,
        (Source::ClaudeCode, "user" | "assistant")
            if ["isMeta", "isSidechain", "isCompactSummary"]
                .iter()
                .all(|k| object[*k] != true) =>
        {
            &object["message"]
        }
        _ => return None,
    };
    let role = body["role"].as_str().or_else(|| {
        (source == Source::ClaudeCode)
            .then(|| object["type"].as_str())
            .flatten()
    })?;
    let user = match role {
        "user" => true,
        "assistant" => false,
        _ => return None,
    };
    let content = &body["content"];
    let text = match content.as_str() {
        Some(s) => s.to_owned(),
        None => content
            .as_array()?
            .iter()
            .filter(|c| {
                matches!(
                    c["type"].as_str(),
                    Some("text" | "input_text" | "output_text")
                )
            })
            .filter_map(|c| c["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n\n"),
    };
    excerpt(&text, user, partial)
}
fn excerpt(text: &str, user: bool, partial: &mut bool) -> Option<Message> {
    let text = text.trim();
    if text.is_empty()
        || [
            "<environment_context>",
            "<system-reminder>",
            "<permissions",
            "<local-command",
            "# AGENTS.md",
        ]
        .iter()
        .any(|p| text.starts_with(p))
    {
        return None;
    }
    let mut chars = text.chars();
    let excerpt = chars.by_ref().take(24000).collect::<String>();
    *partial |= chars.next().is_some();
    Some(Message {
        speaker: Some(user),
        value: excerpt,
    })
}
fn parse(mut text: String, session: bool, source: Source) -> (Vec<Message>, bool) {
    let mut partial = text.len() > LIMIT;
    if partial {
        text.truncate(text.floor_char_boundary(LIMIT));
        if session && !text.ends_with('\n') {
            text.truncate(text.rfind('\n').unwrap_or(0));
        }
    }
    if session {
        // Codex can record the same turn as both a response and its UI event.
        // Remove only adjacent mirrors, never two repeated messages of one kind.
        let mut lines: Vec<Message> = Vec::new();
        let mut last_kind = None;
        for object in text
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        {
            let Some(message) = transcript(&object, source, &mut partial) else {
                continue;
            };
            let event = object["type"] == "event_msg";
            if source == Source::Codex
                && last_kind == Some(!event)
                && lines.last().is_some_and(|last| {
                    last.speaker == message.speaker && last.value == message.value
                })
            {
                last_kind = None;
                continue;
            }
            last_kind = Some(event);
            lines.push(message);
        }
        (lines, partial)
    } else {
        let mut blocks = Vec::new();
        let mut remaining = text.as_str();
        while !remaining.is_empty() {
            let end = remaining.floor_char_boundary(remaining.len().min(12000));
            blocks.push(Message {
                speaker: None,
                value: remaining[..end].into(),
            });
            remaining = &remaining[end..];
        }
        (blocks, partial)
    }
}
pub(super) fn supported_picture(row: &Record) -> bool {
    matches!(
        extension(row.name()).as_str(),
        "png"
            | "jpg"
            | "jpeg"
            | "tif"
            | "tiff"
            | "bmp"
            | "webp"
            | "avif"
            | "heic"
            | "heif"
            | "gif"
            | "mov"
            | "m4v"
            | "mp4"
            | "pdf"
    )
}
pub(super) fn picture(path: &Path, edge: u32) -> Result<egui::ColorImage> {
    let data = modleaf_platform::thumbnail_png(path, edge)?;
    let rgba = image::load_from_memory_with_format(&data, image::ImageFormat::Png)?.into_rgba8();
    Ok(egui::ColorImage::from_rgba_unmultiplied(
        [rgba.width() as usize, rgba.height() as usize],
        rgba.as_raw(),
    ))
}
pub(super) fn load(row: Record, path: PathBuf, task: &Task) -> Result<Loaded> {
    task.update("生成预览", row.name(), 0, 1, 0, 0)?;
    let mut p = Loaded {
        row,
        path,
        lines: vec![],
        partial: false,
        picture: None,
        notice: String::new(),
    };
    let session = p.row.media() == Media::Session;
    if session
        || matches!(
            extension(p.row.name()).as_str(),
            "txt" | "md" | "rtf" | "csv" | "log" | "tsv" | "json" | "jsonl" | "yaml" | "toml"
        )
    {
        if let Ok(text) = text_preview(&p.path, p.row.compressed(), LIMIT + 1) {
            (p.lines, p.partial) = parse(text, session, p.row.source);
        }
    } else if supported_picture(&p.row) {
        p.picture = picture(&p.path, 1024).ok();
    }
    if p.lines.is_empty() && p.picture.is_none() {
        p.notice = if session {
            "这一段中没有可预览的对话。可在 Finder 查看完整副本。"
        } else if extension(p.row.name()) == "dat" {
            "微信专用图片请放回原位后，从原聊天查看。"
        } else {
            "当前格式无法在这里预览。可在 Finder 查看已校验的副本。"
        }
        .to_owned();
    }
    task.check()?;
    Ok(p)
}
impl Preview {
    pub fn new(ctx: &egui::Context, mut p: Loaded) -> Self {
        let texture = p
            .picture
            .take()
            .map(|pic| ctx.load_texture("preview", pic, egui::TextureOptions::LINEAR));
        Self { data: p, texture }
    }
}
impl Desktop {
    pub(super) fn preview(&mut self, ui: &mut Ui, p: &mut Preview) -> bool {
        let mut close = !ui.ctx().wants_keyboard_input()
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Space));
        let mut dispatch = None;
        let d = &p.data;
        let row = &d.row;
        ui.horizontal(|ui| {
            left_label(ui, ui.available_width() - 100., 30., title(file_title(row)))
                .on_hover_text(file_title(row));
            right(ui, |ui| {
                close |= ui
                    .button("关闭预览")
                    .on_hover_text("Esc 或空格关闭预览")
                    .clicked();
            });
        });
        ui.label(caption(format!(
            "{}    ·    {}    ·    已核对 SHA-256{}",
            row.source.label(),
            human(row.bytes),
            if d.partial {
                "    ·    仅显示开头的部分内容"
            } else {
                ""
            }
        )));
        ui.separator();
        let h = (ui.ctx().content_rect().height() - 299.).clamp(205., 640.);
        if let Some(texture) = &p.texture {
            ui.vertical_centered(|ui| {
                let egui::Vec2 { x: w, y } = texture.size_vec2();
                let scale = (ui.available_width() / w).min(h / y).min(1.);
                ui.image((texture.id(), vec2(w * scale, y * scale)));
            });
        } else if !d.notice.is_empty() {
            note(ui, false, &d.notice);
        } else {
            ScrollArea::vertical()
                .max_height(h)
                .id_salt(("content", &row.id))
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for m in &d.lines {
                        if let Some(user) = m.speaker {
                            ui.label(
                                RichText::new(if user { "你" } else { row.source.label() })
                                    .color(LEAF)
                                    .size(13.)
                                    .strong(),
                            );
                        }
                        ui.add(Label::new(&m.value).selectable(true).wrap());
                        if m.speaker.is_some() {
                            ui.add_space(9.);
                        }
                    }
                });
        }
        ui.separator();
        ui.add_enabled_ui(self.can_preview(), |ui| {
            ui.horizontal(|ui| {
                if ui.button("在 Finder 中显示").clicked() {
                    dispatch = Some(false)
                }
                if can_open(row.name()) && ui.add(primary("临时打开")).clicked() {
                    dispatch = Some(true)
                }
                ui.label(caption("修改过的副本将保留。"));
            });
        });
        if let Some(open) = dispatch {
            let r = row.clone();
            let path = d.path.clone();
            self.read_only("重新核对副本", false, move |state, _, _| {
                ensure!(state.cached(&r)?.as_ref() == Some(&path), "临时副本不可用");
                ensure!(!open || can_open(r.name()), "请在 Finder 中打开该格式");
                Ok(Outcome::Dispatch(path, open))
            });
            close = true;
        }
        close
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn transcript_shows_event_only_and_legacy_messages_without_pair_duplicates() {
        let events=[
            r#"{"type":"event_msg","payload":{"type":"user_message","message":"正文"}}"#,
            r#"{"type":"event_msg","payload":{"type":"agent_message","message":"回答"}}"#,
            r#"{"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"回答"}]}}"#,
            r#"{"type":"event_msg","payload":{"type":"user_message","message":"再试"}}"#,
            r#"{"type":"event_msg","payload":{"type":"user_message","message":"再试"}}"#,
            r#"{"type":"event_msg","payload":{"type":"hidden","message":"hidden"}}"#,
        ].join("\n");
        let (items, cropped) = parse(events, true, Source::Codex);
        assert!(!cropped);
        assert_eq!(
            items.iter().map(|x| x.value.as_str()).collect::<Vec<_>>(),
            ["正文", "回答", "再试", "再试"]
        );
        let (items, _) = parse(
            r#"{"type":"user","message":{"content":"original"}}"#.into(),
            true,
            Source::ClaudeCode,
        );
        assert_eq!(items[0].value, "original");
    }
    #[test]
    fn transcript_filters_tools_roles_and_incomplete_suffix() {
        let text=[
            r#"{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"你好"},{"type":"image","text":"hidden"}]}}"#,
            r#"{"type":"message","role":"assistant","content":"好"}"#,
            r#"{"type":"message","role":"user","content":"<environment_context>hidden"}"#,
            r#"{"type":"message","role":"system","content":"hidden"}"#,
            r#"{"type":"response_item","payload":{"type":"tool","role":"user","content":"hidden"}}"#,
            &"x".repeat(LIMIT)
        ].join("\n");
        let (items, cropped) = parse(text, true, Source::Codex);
        assert!(cropped);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].value, "你好");
        assert_eq!(items[1].speaker, Some(false));
        let (items, cropped) = parse(
            r#"{"type":"user","message":{"role":"user","content":"hello"}}"#.to_string(),
            true,
            Source::ClaudeCode,
        );
        assert_eq!(items[0].value, "hello");
        assert!(!cropped);
    }
}
