//! Finder is a witness, never a source of candidate filenames. Accept only
//! the single selected file URL in a new, focused, verified Finder window.
use super::*;
use crate::history_label;
use std::collections::BTreeSet;

const SHOW: &str = "在「访达」中显示";
const UNVERIFIED: &str = "没有核实访达选中的原件，已停止核对";

fn finder_windows(app: &Ax, b: &Budget) -> Result<Vec<Ax>> {
    let mut result = Vec::new();
    for n in windows(app, b)? {
        if n.flags(b).context(UNVERIFIED)?.1 == "AXWindow" {
            result.push(n)
        }
    }
    Ok(result)
}

// In list view Finder can report its desktop scroll area as the focused
// element after revealing a file. In that case accept only a single new,
// non-minimized Finder window, never one selected among several. Both paths
// still require two independent reads of its unique, exact selected file URL.
fn revealed_window(app: &Ax, win: &Ax, b: &Budget) -> bool {
    if !front(app, b) || win.boolean("AXMinimized", b) != Some(false) {
        return false;
    }
    let Some(focus) = app.node("AXFocusedWindow", b) else {
        return false;
    };
    focus == *win
        || (focus.text("AXRole", b).as_deref() == Some("AXScrollArea")
            && finder_windows(app, b)
                .is_ok_and(|wins| wins.len() == 1 && wins.first() == Some(win)))
}

fn selected(node: &Ax, b: &Budget, depth: usize, rows: &mut Vec<Ax>) -> Option<()> {
    let role = node.text("AXRole", b)?;
    if matches!(role.as_str(), "AXOutline" | "AXTable" | "AXList" | "AXGrid") {
        let mut found = node.nodes("AXSelectedRows", 1, b)?;
        if found.is_empty() {
            found = node.nodes("AXSelectedChildren", 1, b)?
        }
        rows.extend(found);
        return Some(());
    }
    if !matches!(
        role.as_str(),
        "AXWindow" | "AXScrollArea" | "AXSplitGroup" | "AXBrowser"
    ) {
        return Some(());
    }
    // A preview pane may host an unrelated document view. Only descend
    // through Finder's own split/scroll container chain to its file list.
    let remaining = depth.checked_sub(1)?;
    for c in node.nodes("AXChildren", 32, b)? {
        selected(&c, b, remaining, rows)?
    }
    Some(())
}

fn paths(node: &Ax, b: &Budget, depth: usize, urls: &mut BTreeSet<PathBuf>) -> Option<()> {
    if let Some(url) = node.selection_url(b) {
        urls.insert(url);
    }
    if depth == 0 {
        return Some(());
    }
    for c in node.nodes("AXChildren", 24, b)? {
        paths(&c, b, depth - 1, urls)?
    }
    Some(())
}

fn one_selection(win: &Ax, b: &Budget) -> Option<PathBuf> {
    let mut rows = Vec::new();
    selected(win, b, 13, &mut rows)?;
    let [row] = rows.as_slice() else {
        trace("lookup:selection-count");
        return None;
    };
    let mut urls = BTreeSet::new();
    paths(row, b, 5, &mut urls)?;
    if urls.len() != 1 {
        trace("lookup:selection-url");
        return None;
    }
    urls.pop_first()
}

fn reveal_menu(n: &Ax, b: &Budget, depth: usize) -> Option<Ax> {
    let role = n.flags(b)?.1;
    if role == "AXMenu" {
        return Some(n.clone());
    }
    if !matches!(role.as_str(), "AXWindow" | "AXGroup" | "AXUnknown") {
        return None;
    }
    let remaining = depth.checked_sub(1)?;
    only(
        n.nodes("AXChildren", 32, b)?
            .iter()
            .filter_map(|x| reveal_menu(x, b, remaining)),
    )
}

fn reveal_item(menu: &Ax, b: &Budget) -> Option<Ax> {
    only(menu.nodes("AXChildren", 48, b)?.into_iter().filter(|n| {
        n.flags(b).is_some_and(|(_, r, _)| r == "AXMenuItem")
            && n.text("AXTitle", b).as_deref() == Some(SHOW)
            && n.node("AXParent", b).as_ref() == Some(menu)
    }))
}

fn item_at(menu: &Ax, item: &Ax, at: [f64; 2], b: &Budget) -> bool {
    let Some(rows) = menu.nodes("AXChildren", 48, b) else {
        return false;
    };
    let hits = rows
        .into_iter()
        .filter(|r| r.rect(b).is_some_and(|box_| box_.contains(at)));
    only(hits).as_ref() == Some(item)
        && item.text("AXTitle", b).as_deref() == Some(SHOW)
        && item.node("AXParent", b).as_ref() == Some(menu)
}

impl Lookup<'_> {
    fn third(&self, b: &Budget) -> Option<Ax> {
        let w = &self.panel.as_ref()?.0;
        let v = windows(&self.app, b).ok()?;
        if v.len() != 3 || !v.contains(&self.main) || !v.contains(w) {
            return None;
        }
        only(v.into_iter().filter(|n| n != w && *n != self.main))
    }

    pub(super) fn owns_menu(&self, menu: &Ax) -> bool {
        let b = self.budget();
        front(&self.app, &b)
            && self.third(&b).as_ref() == Some(menu)
            && menu.pid(&b) == Some(self.process.pid)
    }

    fn open_menu(&mut self, node: &Ax, card: &VisibleCard) -> Result<()> {
        let b = self.budget();
        let w = self.current(&b)?;
        let row = node.rect(&b).context(LAYOUT)?;
        let at = [row.origin[0] + 139., row.origin[1] + row.size[1] * 0.5];
        ensure!(
            row.contains(at)
                && w.rect(&b).is_some_and(|r| r.contains(at))
                && self.verify_bubble(node, card),
            INTERRUPTED
        );
        self.guard()?;
        let b = self.budget();
        self.input
            .click(at, true, |hit| {
                hit == node
                    && hit.pid(&b) == Some(self.process.pid)
                    && focused(&self.app, &w, &b)
                    && hit
                        .text("AXTitle", &b)
                        .and_then(|t| history_label::parse(&card.chat, &t))
                        .as_ref()
                        == Some(card)
            })
            .context(INTERRUPTED)?;
        self.delay(230)?;
        let popup = self.third(&self.budget()).context(UNVERIFIED)?;
        ensure!(self.owns_menu(&popup), INTERRUPTED);
        self.menu = Some(popup);
        Ok(())
    }

    fn show_selection(&mut self) -> Result<bool> {
        let b = self.budget();
        let popup = self.menu.clone().context(LAYOUT)?;
        let menu = reveal_menu(&popup, &b, 4).context("微信文件菜单不可用，已暂停核对")?;
        let Some(item) = reveal_item(&menu, &b) else {
            trace("lookup:no-finder-item");
            self.guard()?;
            ensure!(self.owns_menu(&popup), INTERRUPTED);
            self.input.escape(self.process.pid).context(INTERRUPTED)?;
            self.delay(190)?;
            self.current(&self.budget())?;
            self.menu = None;
            return Ok(false);
        };
        let r = item.rect(&b).context(LAYOUT)?;
        let at = [r.origin[0] + r.size[0] * 0.5, r.origin[1] + r.size[1] * 0.5];
        ensure!(
            r.size[0] >= 24.
                && r.size[1] >= 14.
                && menu.rect(&b).is_some_and(|v| v.contains(at))
                && item.enabled(&b)
                && item_at(&menu, &item, at, &b),
            UNVERIFIED
        );
        self.delay(125)?;
        let b = self.budget();
        ensure!(
            self.owns_menu(&popup)
                && reveal_item(&menu, &b).as_ref() == Some(&item)
                && item.rect(&b).is_some_and(|v| v.near(r)),
            INTERRUPTED
        );
        self.input
            .click(at, false, |hit| {
                (*hit == menu || *hit == item)
                    && hit.pid(&b) == Some(self.process.pid)
                    && front(&self.app, &b)
                    && item_at(&menu, &item, at, &b)
            })
            .context(UNVERIFIED)?;
        Ok(true)
    }

    fn focus_search(&self) -> Result<()> {
        let w = &self.panel.as_ref().context(LAYOUT)?.0;
        self.guard()?;
        let b = self.budget();
        if !front(&self.app, &b) {
            ensure!(front(&self.finder, &b) && self.app.activate(), INTERRUPTED);
            self.delay(260)?;
        }
        let b = self.budget();
        if !focused(&self.app, w, &b) {
            ensure!(
                front(&self.app, &b)
                    && windows(&self.app, &b)?.contains(w)
                    && w.text("AXTitle", &b).as_deref() == Some(HISTORY)
                    && self.input.quiet()
                    && w.action("AXRaise"),
                INTERRUPTED
            );
            self.delay(205)?;
        }
        self.current(&self.budget())?;
        Ok(())
    }

    // Finder may expose the new window while still populating its file
    // list. Read-only retries must never turn an actual mismatch into a hit.
    // Keep the same AXWindow, including across an incomplete observation.
    fn stable_selection(
        &self,
        before: &[Ax],
        month: &str,
        path: &Path,
    ) -> Result<(Ax, PathBuf, Ax)> {
        let mut opened: Option<Ax> = None;
        let mut previous = false;
        for attempt in 0..10 {
            if attempt > 0 {
                self.delay(135)?;
            }
            let matched = std::mem::take(&mut previous);
            let b = self.budget();
            ensure!(front(&self.finder, &b), INTERRUPTED);
            let Ok(now) = finder_windows(&self.finder, &b) else {
                trace("lookup:finder-loading");
                continue;
            };
            ensure!(before.iter().all(|old| now.contains(old)), INTERRUPTED);
            if now.len() == before.len() && opened.is_none() {
                continue;
            }
            let win = only(now.into_iter().filter(|n| !before.contains(n))).context(UNVERIFIED)?;
            ensure!(opened.as_ref().is_none_or(|old| *old == win), INTERRUPTED);
            opened.get_or_insert_with(|| win.clone());
            let b = self.budget();
            if !revealed_window(&self.finder, &win, &b) {
                trace("lookup:finder-focus-pending");
                continue;
            }
            ensure!(
                win.pid(&b) == Some(self.finder_process.pid)
                    && win.text("AXTitle", &b).as_deref() == Some(month)
                    && win.nodes("AXSheets", 1, &b).is_some_and(|v| v.is_empty()),
                UNVERIFIED
            );
            let Some(selected) = one_selection(&win, &self.budget()) else {
                trace("lookup:finder-list-pending");
                continue;
            };
            if selected.as_os_str() != path.as_os_str() {
                trace("lookup:selection-mismatch");
                anyhow::bail!("访达选中的文件路径不同，已保留归档");
            }
            if !matched {
                trace("lookup:finder-selected");
                previous = true;
                continue;
            }
            let b = self.budget();
            let Some(close) = win.node("AXCloseButton", &b) else {
                trace("lookup:close-pending");
                continue;
            };
            if !close
                .flags(&b)
                .is_some_and(|(_, r, s)| r == "AXButton" && s == "AXCloseButton")
                || close.pid(&b) != Some(self.finder_process.pid)
                || !close.enabled(&b)
                || !revealed_window(&self.finder, &win, &b)
            {
                trace("lookup:finder-unsettled");
                continue;
            }
            self.guard()?;
            return Ok((win, selected, close));
        }
        anyhow::bail!(UNVERIFIED)
    }

    pub(super) fn reveal(
        &mut self,
        node: &Ax,
        card: &VisibleCard,
        path: &Path,
    ) -> Result<Option<PathBuf>> {
        let month = path
            .parent()
            .and_then(Path::file_name)
            .and_then(|n| n.to_str())
            .context(UNVERIFIED)?;
        let b = self.budget();
        let before = finder_windows(&self.finder, &b)?;
        for win in &before {
            if win.text("AXTitle", &b).as_deref() == Some(month) {
                trace("lookup:folder-in-use");
                return Ok(None);
            }
        }
        trace("lookup:file-menu");
        self.open_menu(node, card)?;
        trace("lookup:reveal");
        if !self.show_selection()? {
            return Ok(None);
        }
        trace("lookup:finder-transition");
        for _ in 0..18 {
            self.delay(85)?;
            if front(&self.finder, &self.budget()) {
                break;
            }
            // During the switch neither process may report AXFrontmost.
            // Wait passively. No further action until Finder itself is focused.
        }
        ensure!(front(&self.finder, &self.budget()), UNVERIFIED);
        trace("lookup:finder-active");
        self.menu = None;
        self.delay(365)?;
        trace("lookup:new-finder");
        let (win, selected, close) = self.stable_selection(&before, month, path)?;
        self.guard()?;
        trace("lookup:close-finder");
        // Finder can destroy its AX object before the action reply arrives.
        // Only the observed change to the window set proves it closed.
        if !close.action("AXPress") {
            trace("lookup:check-close");
        }
        // Finder may keep the closing AXWindow alive for the animation.
        // Do not press close twice or act on a replacement.
        let mut closed = false;
        for _ in 0..13 {
            self.delay(98)?;
            let Ok(now) = finder_windows(&self.finder, &self.budget()) else {
                // During close Finder briefly exposes an invalid AXWindow.
                // Wait without acting. A missing or unreadable list is never
                // evidence that our window closed.
                trace("lookup:closing-animation");
                continue;
            };
            ensure!(
                before.iter().all(|old| now.contains(old))
                    && now.iter().all(|n| before.contains(n) || n == &win),
                INTERRUPTED
            );
            if now.len() == before.len() {
                closed = true;
                break;
            }
        }
        ensure!(closed, INTERRUPTED);
        self.input.restore();
        trace("lookup:return");
        self.focus_search()?;
        ensure!(self.verify_bubble(node, card), INTERRUPTED);
        trace("lookup:verified");
        Ok(Some(selected))
    }
}
