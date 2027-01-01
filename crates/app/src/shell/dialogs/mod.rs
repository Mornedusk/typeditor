use super::*;

mod palette;
mod shortcuts;

pub(in crate::shell) use palette::{Palette, fuzzy};
pub(in crate::shell) use shortcuts::{SHORTCUTS, keys};

#[derive(Clone)]
pub(super) enum Modal {
    Palette,
    About,
    Settings,
    Export,
    NewProject,
    Number(K),
    Create(PathBuf),
    Unsaved(Option<FileId>),
    #[cfg(feature = "desktop")]
    Url(String),
}

impl Workbench {
    pub(super) fn show(&mut self, modal: Modal, w: &mut Window, cx: &mut Cx) {
        self.dismiss_menu(w, cx);
        if self.overlay.modal.is_none() {
            self.overlay.restore = w.focused(cx)
        }
        self.unmount_settings(cx);
        self.motion.exiting_sheet = None;
        self.motion.exiting_wizard = None;
        if matches!(self.overlay.modal, Some(Modal::NewProject))
            && !matches!(modal, Modal::NewProject)
        {
            self.home.wizard = None;
        }
        if matches!(modal, Modal::About) {
            self.overlay.about = about::AboutState::default();
        }
        if matches!(modal, Modal::Settings) {
            if self.settings.needs_harness_detection() {
                self.detect_harnesses(false, w, cx);
            }
            self.settings.reset_input();
            self.settings.begin_dialog();
            self.mount_settings(w, cx);
        }
        self.motion.exiting_modal = None;
        self.overlay.modal = Some(modal);
        self.overlay.hud = false;
        self.overlay.notice = None;
        w.focus(&self.focus, cx);
        cx.notify()
    }
    pub(super) fn dismiss(&mut self, w: &mut Window, cx: &mut Cx) {
        self.session.close_queue.clear();
        self.session.closing = None;
        self.unmount_settings(cx);
        if let Some(modal) = self.overlay.modal.take() {
            if matches!(modal, Modal::NewProject) {
                self.motion.exiting_wizard = self.home.wizard.take().map(Box::new);
            }
            self.motion.exiting_modal = Some(modal);
        }
        self.overlay.notice = None;
        self.overlay.palette.cancel();
        if let Some(f) = self.overlay.restore.take() {
            w.focus(&f, cx)
        } else {
            self.focus_editor(w, cx)
        }
        cx.notify()
    }
    pub(super) fn confirm(&mut self, w: &mut Window, cx: &mut Cx) {
        match self.overlay.modal.clone() {
            Some(Modal::Settings) => self.confirm_setting(w, cx),
            Some(Modal::Palette) => self.confirm_palette(w, cx),
            Some(Modal::NewProject) => self.create_project(w, cx),
            Some(Modal::Number(k)) => {
                let n = self
                    .overlay
                    .input
                    .read(cx)
                    .value()
                    .trim()
                    .parse::<u32>()
                    .unwrap_or_default();
                match k {
                    K::JumpToPage if n > 0 && n <= self.total().unwrap_or(0) => {
                        self.dismiss(w, cx);
                        self.intent(
                            AppIntent::JumpToPage(PagePosition {
                                page_1based: n,
                                x_pt: 0.,
                                y_pt: 0.,
                            }),
                            w,
                            cx,
                        )
                    }
                    K::Zoom if (1..=6400).contains(&n) => {
                        self.dismiss(w, cx);
                        self.preview(PreviewCommand::Zoom(n as f64 / 100.), cx)
                    }
                    K::GoToLine
                        if n > 0
                            && self.editor().is_some_and(|v| {
                                n as usize <= v.read(cx).snapshot().lines_len()
                            }) =>
                    {
                        self.dismiss(w, cx);
                        if let Some(view) = self.editor() {
                            if self.layout.preset == LayoutPreset::Review {
                                self.layout(LayoutPreset::Split, w, cx)
                            }
                            self.layout.temporary = false;
                            self.jump(
                                view.read(cx).snapshot().line_start_offset(n as usize - 1),
                                self.now(),
                                w,
                                cx,
                            );
                        }
                    }
                    _ => self.notify_error(
                        if k == K::JumpToPage {
                            K::InvalidPage
                        } else {
                            K::InvalidRange
                        },
                        "",
                        cx,
                    ),
                }
            }
            #[cfg(feature = "desktop")]
            Some(Modal::Url(url)) => {
                cx.open_url(&url);
                self.dismiss(w, cx)
            }
            Some(Modal::Create(dir)) => {
                self.dismiss(w, cx);
                work(
                    w,
                    cx,
                    move || project::create_main(&dir),
                    |s, result, w, cx| match result {
                        Ok(path) => s.open(path, w, cx),
                        Err(e) => s.notify_error(K::SaveFailed, e, cx),
                    },
                )
            }
            _ => {}
        }
    }

    pub(super) fn dialog(&self, modal: &Modal, w: &mut Window, cx: &mut Cx) -> Div {
        let ui = self.ui();
        let (title, body) = match modal {
            Modal::About => (self.t(K::About), self.about_body(w, cx)),
            Modal::Palette => (
                self.t(if self.overlay.palette.main {
                    K::SwitchMainEntry
                } else {
                    K::CommandSearch
                }),
                self.palette_body(w, cx),
            ),
            Modal::Settings => (self.t(K::Settings), self.settings_surface(w, cx)),
            Modal::Export => (self.t(K::Export), self.export_body(cx)),
            Modal::NewProject => (self.t(K::WelcomeNewProject), self.new_project_body(cx)),
            Modal::Unsaved(id) => {
                let target = *id;
                let names = self
                    .session
                    .tabs
                    .iter()
                    .filter(|t| target.map_or_else(|| t.dirty(cx), |id| id == t.id))
                    .map(|t| name(&t.path))
                    .collect::<Vec<_>>()
                    .join(" · ");
                (
                    self.t(K::SaveChanges),
                    col().gap_3().child(names).child(
                        row()
                            .gap_2()
                            .child(self.action(
                                "discard",
                                self.t(K::Discard),
                                false,
                                cx,
                                move |s, w, cx| {
                                    let remaining = std::mem::take(&mut s.session.close_queue);
                                    s.dismiss(w, cx);
                                    s.session.close_queue = remaining;
                                    if let Some(id) = target {
                                        s.close_tab(id, true, w, cx)
                                    } else {
                                        s.close_canvas(w, cx);
                                        w.remove_window()
                                    }
                                },
                            ))
                            .child(spacer())
                            .child(self.button(K::Close, self.t(K::Cancel), false, cx))
                            .child(self.primary_action(
                                "save",
                                self.t(K::Save),
                                "save",
                                cx,
                                move |s, w, cx| {
                                    let remaining = std::mem::take(&mut s.session.close_queue);
                                    s.dismiss(w, cx);
                                    s.session.close_queue = remaining;
                                    s.save_and_close(target, w, cx);
                                },
                            )),
                    ),
                )
            }
            other => {
                let (title, content) = match other {
                    Modal::Create(dir) => (K::CreateMain, div().child(dir.display().to_string())),
                    #[cfg(feature = "desktop")]
                    Modal::Url(url) => (K::OpenExternalLink, div().child(url.clone())),
                    Modal::Number(k) => (
                        *k,
                        div().child(surface::text_field(
                            &self.overlay.input,
                            self.theme.mode(),
                            cx,
                        )),
                    ),
                    _ => unreachable!(),
                };
                (
                    self.t(title),
                    col()
                        .gap_3()
                        .child(content)
                        .child(row().justify_end().child(self.primary_action(
                            "confirm",
                            self.t(K::Confirm),
                            "check",
                            cx,
                            Self::confirm,
                        ))),
                )
            }
        };
        let panel = match modal {
            Modal::Settings => Some(("settings", 968., 688.)),
            Modal::About => Some(("about", 620., 540.)),
            Modal::NewProject => Some(("new-project", 700., 560.)),
            _ => None,
        };
        let header = row()
            .child(
                div()
                    .text_size(px(if panel.is_some() { 15. } else { 16. }))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title.clone()),
            )
            .child(spacer())
            .child(
                (if matches!(modal, Modal::Settings) {
                    self.action("settings-close", "", false, cx, Self::finish_settings)
                } else {
                    self.button(K::Close, "", false, cx)
                })
                .when(panel.is_some(), |d| d.size(px(24.)).p_0().tab_index(0))
                .icon_hint(self.t(K::Close))
                .child(chrome::icon("x", 14., ui.text_primary)),
            );
        let size = content_bounds(w).size;
        let frame = col()
            .id("workbench-dialog")
            .role(Role::Dialog)
            .aria_label(title)
            .max_w(size.width - px(28.))
            .max_h(size.height - px(48.))
            .rounded(px(DIALOG_RADIUS))
            .border_1()
            .border_color(rgb(ui.border_strong))
            .bg(rgb(self.theme.dialog_bg()))
            .shadow_md();
        let dialog = if let Some((name, width, height)) = panel {
            frame
                .debug_selector(move || format!("{name}-dialog"))
                .when(matches!(modal, Modal::About), |d| {
                    d.on_mouse_down_out(cx.listener(|s, e: &MouseDownEvent, w, cx| {
                        if e.button == MouseButton::Left {
                            s.dismiss(w, cx);
                        }
                    }))
                })
                .w(px(width))
                .h(px(height))
                .max_w(size.width - px(32.))
                .max_h(size.height - px(32.))
                .p_0()
                .gap_0()
                .overflow_hidden()
                .child(
                    header
                        .debug_selector(move || format!("{name}-header"))
                        .h(px(40.))
                        .line_height(px(20.))
                        .flex_shrink_0()
                        .pl(px(16.))
                        .pr(px(if matches!(modal, Modal::Settings) {
                            16.
                        } else {
                            8.
                        }))
                        .border_b_1()
                        .border_color(rgb(ui.border_subtle)),
                )
                .child(body)
        } else {
            frame.w(px(620.)).p(px(18.)).gap_3().child(header).child(
                div()
                    .id("dialog-scroll")
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(body),
            )
        };
        surface::modal_shell(self.theme, self.motion.modal, dialog)
    }
}
