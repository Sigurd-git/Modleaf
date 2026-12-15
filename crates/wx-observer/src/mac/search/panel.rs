use super::*;
use crate::history_label;

const SEARCH: &str = "搜索";
const QUOTE: &str = "聊天记录";
const LEFT: &str = "search_list";
const RESULTS: &str = "message_list";

fn local_query(name: &str) -> String {
    // Current builds limit the AX field. A prefix can widen the result set
    // but the full, untruncated name is mandatory for the final match.
    let mut units = 0;
    name.chars()
        .take_while(|c| {
            units += c.len_utf16();
            units <= 28
        })
        .collect::<String>()
        .trim_end()
        .to_owned()
}

fn query_terms(name: &str, disk: &str) -> Vec<String> {
    let mut terms = Vec::new();
    let stem = name.rsplit_once('.').map_or(name, |p| p.0);
    let fragment = stem
        .split(|c: char| !c.is_alphanumeric())
        .max_by_key(|s| s.chars().count())
        .unwrap_or_default();
    let short: String = fragment.chars().take(15).collect();
    for term in [name, disk, stem, &short] {
        let q = local_query(term);
        if q.chars().count() >= 4 && q != NEUTRAL && !terms.contains(&q) {
            terms.push(q);
        }
    }
    terms
}

fn all_history(title: &str) -> bool {
    let Some(t) = title.strip_prefix("查看全部").map(str::trim) else {
        return false;
    };
    let Some(count) = t
        .strip_prefix('(')
        .and_then(|s| s.strip_suffix(')'))
        .or_else(|| t.strip_prefix('（').and_then(|s| s.strip_suffix('）')))
    else {
        return false;
    };
    let digits = count.strip_suffix('+').unwrap_or(count);
    !digits.is_empty() && digits.len() <= 8 && digits.bytes().all(|c| c.is_ascii_digit())
}

fn find_list(w: &Ax, id: &str, b: &Budget) -> Option<Ax> {
    only(w.nodes("AXChildren", 38, b)?.into_iter().filter(|item| {
        item.flags(b)
            .is_some_and(|(key, r, _)| key == id && r == "AXList")
    }))
}

fn is_field(n: &Ax, b: &Budget) -> bool {
    n.flags(b)
        .is_some_and(|(id, role, _)| id.is_empty() && role == "AXTextArea")
        && n.text("AXTitle", b).as_deref() == Some(SEARCH)
}

fn owned_pair(app: &Ax, main: &Ax, other: &Ax, b: &Budget) -> bool {
    other != main
        && windows(app, b).is_ok_and(|v| v.len() == 2 && v.contains(main) && v.contains(other))
}

fn title(n: &Ax, b: &Budget) -> Option<String> {
    n.flags(b).filter(|(_, r, _)| r == "AXStaticText")?;
    n.text("AXTitle", b)
}

fn row_inside(n: &Ax, list: &Ax, b: &Budget) -> bool {
    n.rect(b).zip(list.rect(b)).is_some_and(|(r, l)| {
        r.size[0] > 100. && r.size[1] > 14. && r.intersection(l).is_some_and(|i| i.near(r))
    })
}

fn location(n: &Ax, b: &Budget) -> Result<[f64; 2]> {
    let r = n.rect(b).context(LAYOUT)?;
    Ok([r.origin[0] + r.size[0] * 0.5, r.origin[1] + r.size[1] * 0.5])
}

impl Lookup<'_> {
    fn menu_search(&self) -> Result<Ax> {
        let b = self.budget();
        let bar = self.app.node("AXMenuBar", &b).context(LAYOUT)?;
        let edit = only(children(&bar, 30, &b)?.into_iter().filter(|n| {
            n.flags(&b).is_some_and(|(_, r, _)| r == "AXMenuBarItem")
                && n.text("AXTitle", &b).as_deref() == Some("编辑")
        }))
        .context(LAYOUT)?;
        let menu = only(children(&edit, 1, &b)?.into_iter()).context(LAYOUT)?;
        let b = self.budget();
        only(children(&menu, 60, &b)?.into_iter().filter(|n| {
            n.flags(&b).is_some_and(|(_, r, _)| r == "AXMenuItem")
                && n.text("AXTitle", &b).as_deref() == Some(SEARCH)
                && n.text("AXMenuItemCmdChar", &b).as_deref() == Some("F")
                && n.enabled(&b)
        }))
        .context(LAYOUT)
    }

    pub(super) fn owns_popup(&self, popup: &Ax, t: &Ax, b: &Budget) -> bool {
        let Some((box_, w)) = t.rect(b).zip(self.main.rect(b)) else {
            return false;
        };
        let dx = box_.origin[0] + box_.size[0] * 0.5 - w.origin[0];
        let dy = box_.origin[1] + box_.size[1] * 0.5 - w.origin[1];
        (70.0..330.).contains(&dx)
            && (5.0..48.).contains(&dy)
            && is_field(t, b)
            && t.pid(b) == Some(self.process.pid)
            && front(&self.app, b)
            && self.app.node("AXFocusedUIElement", b).as_ref() == Some(t)
            && owned_pair(&self.app, &self.main, popup, b)
            && find_list(popup, LEFT, b).is_some()
    }

    /// Only the generic extension goes into the combined search bar, where
    /// WeChat may offer Internet suggestions. Never select such a suggestion.
    fn history_button(&self, results: &Ax, b: &Budget) -> Result<Ax> {
        let rows = children(results, 48, b)?;
        let headers: Vec<_> = rows
            .iter()
            .enumerate()
            .filter(|(_, n)| {
                title(n, b).as_deref() == Some(QUOTE) && n.rect(b).is_some_and(|r| r.size[1] == 32.)
            })
            .collect();
        let [(index, _)] = headers.as_slice() else {
            anyhow::bail!("暂时没有可用的聊天记录入口")
        };
        let section = &rows[index + 1..];
        let mut chats = 0;
        for n in section.iter().take(4) {
            let label = title(n, b).context(LAYOUT)?;
            let r = n.rect(b).context(LAYOUT)?;
            if !row_inside(n, results, b) {
                anyhow::bail!(LAYOUT)
            }
            if r.size[1] == 88. && !label.is_empty() {
                chats += 1;
            } else if r.size[1] == 34. && chats > 0 && all_history(&label) {
                return Ok(n.clone());
            } else {
                break;
            }
        }
        ensure!((1..=3).contains(&chats), LAYOUT);
        Ok(section[0].clone())
    }

    pub(super) fn open_history(&mut self) -> Result<()> {
        trace("lookup:edit-menu");
        // Menu availability can lag AXFrontmost after a Space transition.
        // Retry only a read, never the action.
        let action = match self.menu_search() {
            Ok(item) => item,
            Err(_) => {
                trace("lookup:menu-pending");
                self.delay(480)?;
                self.menu_search()
                    .context("微信的「编辑 → 搜索」暂不可用")?
            }
        };
        self.guard()?;
        let b = self.budget();
        trace("lookup:open-menu");
        ensure!(
            focused(&self.app, &self.main, &b)
                && windows(&self.app, &b)?.len() == 1
                && action.pid(&b) == Some(self.process.pid)
                && self.input.quiet()
                && action.action("AXPress"),
            LAYOUT
        );
        self.delay(360)?;
        trace("lookup:empty-search");
        let b = self.budget();
        let popup = only(
            windows(&self.app, &b)?
                .into_iter()
                .filter(|w| *w != self.main),
        )
        .context(LAYOUT)?;
        let t = self.app.node("AXFocusedUIElement", &b).context(LAYOUT)?;
        ensure!(
            self.owns_popup(&popup, &t, &b) && t.text("AXValue", &b).as_deref() == Some(""),
            LAYOUT
        );
        self.popup = Some((popup.clone(), t.clone()));
        self.guard()?;
        ensure!(t.set_query(NEUTRAL), LAYOUT);
        self.delay(890)?;
        trace("lookup:history-section");
        let mut expected = None;
        let mut clicked = false;
        for _ in 0..5 {
            let b = self.budget();
            ensure!(
                self.owns_popup(&popup, &t, &b)
                    && t.text("AXValue", &b).as_deref() == Some(NEUTRAL),
                LAYOUT
            );
            let results = find_list(&popup, LEFT, &b).context(LAYOUT)?;
            let button = self.history_button(&results, &b)?;
            let at = location(&button, &b)?;
            let current = (button.clone(), at, title(&button, &b));
            if expected.as_ref() == Some(&current) {
                self.guard()?;
                trace("lookup:stable-entry");
                let b = self.budget();
                ensure!(self.owns_popup(&popup, &t, &b), INTERRUPTED);
                self.input
                    .click(at, false, |hit| {
                        *hit == button
                            && hit.pid(&b) == Some(self.process.pid)
                            && front(&self.app, &b)
                            && title(hit, &b) == current.2
                            && t.text("AXValue", &b).as_deref() == Some(NEUTRAL)
                    })
                    .context(INTERRUPTED)?;
                clicked = true;
                break;
            }
            expected = Some(current);
            self.delay(165)?;
        }
        ensure!(clicked, "微信仍在更新搜索结果，已暂停核对");
        self.delay(580)?;
        trace("lookup:dedicated-panel");
        let b = self.budget();
        let win = only(
            windows(&self.app, &b)?
                .into_iter()
                .filter(|w| *w != self.main),
        )
        .context(LAYOUT)?;
        ensure!(
            win != popup
                && focused(&self.app, &win, &b)
                && win.text("AXTitle", &b).as_deref() == Some(HISTORY),
            LAYOUT
        );
        let field = only(
            children(&win, 38, &b)?
                .into_iter()
                .filter(|n| is_field(n, &b)),
        )
        .context(LAYOUT)?;
        ensure!(self.owns_panel(&win, &field, NEUTRAL, &b), LAYOUT);
        self.popup = None;
        self.panel = Some((win, field, NEUTRAL.to_owned()));
        self.input.restore();
        Ok(())
    }

    pub(super) fn owns_panel(&self, win: &Ax, t: &Ax, q: &str, b: &Budget) -> bool {
        win.pid(b) == Some(self.process.pid)
            && owned_pair(&self.app, &self.main, win, b)
            && focused(&self.app, win, b)
            && win.text("AXTitle", b).as_deref() == Some(HISTORY)
            && win.boolean("AXMinimized", b) == Some(false)
            && is_field(t, b)
            && t.pid(b) == Some(self.process.pid)
            && t.text("AXValue", b).as_deref() == Some(q)
            && win.nodes("AXChildren", 38, b).is_some_and(|nodes| {
                nodes.contains(t)
                    && ["日期", "发送人"].iter().all(|label| {
                        nodes.iter().any(|n| {
                            n.flags(b).is_some_and(|(_, r, _)| r == "AXButton")
                                && n.text("AXTitle", b).as_deref() == Some(label)
                        })
                    })
            })
    }

    pub(super) fn current(&self, b: &Budget) -> Result<Ax> {
        let (w, f, q) = self.panel.as_ref().context(INTERRUPTED)?;
        ensure!(self.owns_panel(w, f, q, b), INTERRUPTED);
        Ok(w.clone())
    }

    fn set(&mut self, q: &str) -> Result<()> {
        self.guard()?;
        let b = self.budget();
        self.current(&b)?;
        let (_, field, old) = self.panel.as_mut().context(LAYOUT)?;
        ensure!(self.input.quiet() && field.set_query(q), LAYOUT);
        *old = q.to_owned();
        Ok(())
    }

    fn one_chat(&self) -> Result<Option<(Ax, String)>> {
        let b = self.budget();
        let w = self.current(&b)?;
        let Some(left) = find_list(&w, LEFT, &b) else {
            trace("lookup:no-chat-list");
            return Ok(None);
        };
        let Some(items) = left.nodes("AXChildren", 1, &b) else {
            trace("lookup:multiple-chats");
            return Ok(None);
        };
        let [row] = items.as_slice() else {
            return Ok(None);
        };
        // Single-result and grouped conversation rows have distinct heights.
        if !row_inside(row, &left, &b)
            || !row.rect(&b).is_some_and(|r| matches!(r.size[1], 68. | 88.))
        {
            trace("lookup:row-shape");
            return Ok(None);
        }
        let chat = title(row, &b).context(LAYOUT)?;
        if chat.is_empty()
            || chat.len() > 512
            || chat.chars().any(char::is_control)
            || chat.trim() != chat
            || [HISTORY, QUOTE, "搜索网络结果"].contains(&chat.as_str())
        {
            trace("lookup:chat-label");
            return Ok(None);
        }
        Ok(Some((row.clone(), chat)))
    }

    fn messages(&self, chat: &str) -> Result<Option<Vec<(Ax, VisibleCard)>>> {
        let b = self.budget();
        let w = self.current(&b)?;
        let Some(list) = find_list(&w, RESULTS, &b) else {
            trace("lookup:no-messages");
            return Ok(None);
        };
        let Some(rows) = list.nodes("AXChildren", 10, &b) else {
            return Ok(None);
        };
        if rows.is_empty() {
            return Ok(None);
        }
        let mut candidates = Vec::new();
        for node in rows {
            if !row_inside(&node, &list, &b)
                || !node
                    .flags(&b)
                    .is_some_and(|(id, r, _)| id == "chat_bubble_item_view" && r == "AXStaticText")
            {
                trace("lookup:message-geometry");
                return Ok(None);
            }
            let Some(value) = node.text("AXTitle", &b) else {
                return Ok(None);
            };
            // A standalone line of text can include the search term.
            // It cannot be a file label. Unknown multi-line rows still veto.
            if !value.is_empty() && !value.contains('\n') && value != "文件" {
                continue;
            }
            let Some(card) = history_label::parse(chat, &value) else {
                trace(if value.starts_with("文件\n") {
                    "lookup:unknown-file-label"
                } else {
                    "lookup:non-file"
                });
                return Ok(None);
            };
            candidates.push((node, card));
        }
        Ok(Some(candidates))
    }

    pub(super) fn find_card(
        &mut self,
        name: &str,
        disk: &str,
        matches: &impl Fn(&VisibleCard) -> bool,
    ) -> Result<Option<(Ax, VisibleCard)>> {
        let mut candidate = None;
        for q in query_terms(name, disk) {
            trace("lookup:reset");
            self.set("")?;
            self.delay(230)?;
            let b = self.budget();
            let w = self.current(&b)?;
            for id in [LEFT, RESULTS] {
                if let Some(list) = find_list(&w, id, &b) {
                    ensure!(
                        children(&list, 1, &b)?.is_empty(),
                        "微信未清空上一轮搜索，已停止核对"
                    );
                }
            }
            trace("lookup:local-query");
            self.set(&q)?;
            self.delay(685)?;
            if let Some(pair) = self.one_chat()? {
                candidate = Some(pair);
                break;
            }
            let b = self.budget();
            let w = self.current(&b)?;
            // Never refine a known conflict into an apparently unique result.
            // Only fall back when WeChat returns no conversation list.
            if find_list(&w, LEFT, &b).is_some() {
                return Ok(None);
            }
        }
        let Some((row, chat)) = candidate else {
            trace("lookup:no-unique-chat");
            return Ok(None);
        };
        self.delay(180)?;
        let first = (row.clone(), chat.clone());
        if self.one_chat()?.as_ref() != Some(&first) {
            return Ok(None);
        }
        let b = self.budget();
        let w = self.current(&b)?;
        if find_list(&w, RESULTS, &b)
            .is_some_and(|l| !l.nodes("AXChildren", 1, &b).is_some_and(|v| v.is_empty()))
        {
            return Ok(None);
        }
        trace("lookup:select-chat");
        let point = location(&row, &b)?;
        self.guard()?;
        let b = self.budget();
        self.input
            .click(point, false, |hit| {
                if *hit != row {
                    trace("lookup:hit-changed");
                    return false;
                }
                if !focused(&self.app, &w, &b) {
                    trace("lookup:focus-changed");
                    return false;
                }
                if title(hit, &b).as_deref() != Some(&chat) {
                    trace("lookup:title-changed");
                    return false;
                }
                hit.pid(&b) == Some(self.process.pid)
            })
            .context(INTERRUPTED)?;
        trace("lookup:chat-selected");
        self.delay(420)?;
        self.input.restore();
        trace("lookup:inspect-messages");
        let Some(initial) = self.messages(&chat)? else {
            trace("lookup:unknown-result");
            return Ok(None);
        };
        self.delay(210)?;
        if self.one_chat()?.as_ref() != Some(&first)
            || self.messages(&chat)?.as_ref() != Some(&initial)
        {
            trace("lookup:unstable");
            return Ok(None);
        }
        let mut hits = initial.into_iter().filter(|(_, card)| matches(card));
        let Some(hit) = hits.next() else {
            trace("lookup:no-file");
            return Ok(None);
        };
        if hits.next().is_some() {
            trace("lookup:ambiguous-file");
            return Ok(None);
        }
        Ok(Some(hit))
    }

    pub(super) fn verify_bubble(&self, node: &Ax, card: &VisibleCard) -> bool {
        self.one_chat()
            .ok()
            .flatten()
            .is_some_and(|(_, chat)| chat == card.chat)
            && self
                .messages(&card.chat)
                .ok()
                .flatten()
                .is_some_and(|items| {
                    // Reject a second indistinguishable result appearing while
                    // the menu or Finder was open, even on a different row.
                    let mut found = items.iter().filter(|(_, c)| {
                        c.name == card.name
                            && (card.size.is_empty() || c.size.is_empty() || card.size == c.size)
                    });
                    found.next().is_some_and(|(n, c)| n == node && c == card)
                        && found.next().is_none()
                })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn never_guess_section_or_break_surrogates() {
        assert_eq!(
            query_terms("name.pdf", "name(1).pdf"),
            ["name.pdf", "name(1).pdf", "name"]
        );
        assert!(all_history("查看全部(28)"));
        assert!(all_history("查看全部 （99+）"));
        assert!(!all_history("其他查看全部(2)"));
        assert!(!all_history("查看全部(2)\n搜索网络结果"));
        assert_eq!(
            local_query(&format!("{}😀.pdf", "a".repeat(27))),
            "a".repeat(27)
        );
    }
}
