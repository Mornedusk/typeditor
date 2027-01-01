use super::archive;
use crate::shell::*;
use typeditor_editor::view::EditorAssetDrop;

impl Workbench {
    pub(in crate::shell) fn import_assets(
        &mut self,
        view: &Editor,
        event: &EditorAssetDrop,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let Some(project) = self.session.project.as_ref() else {
            return;
        };
        let Some(tab) = self
            .active()
            .filter(|tab| tab.view == *view && project::is_typ(&tab.path))
        else {
            return;
        };
        if self.session.closing.is_some()
            || self.overlay.modal.is_some()
            || view.read(cx).is_composing(cx)
        {
            return;
        }

        let root = project.root().to_owned();
        let epoch = project.wanted.project_epoch;
        let path = tab.path.clone();
        let document = path.clone();
        let revision = view.read(cx).revision();
        let view = view.downgrade();
        let EditorAssetDrop { range, source } = event.clone();
        work(
            w,
            cx,
            move || archive(&root, &document, source),
            move |s, result, w, cx| {
                if s.session
                    .project
                    .as_ref()
                    .is_none_or(|project| project.wanted.project_epoch != epoch)
                {
                    return;
                }
                if !matches!(&result, Ok(asset) if !asset.wrote_files) {
                    s.refresh_files(w, cx);
                }
                let Some(view) = view.upgrade().filter(|view| {
                    s.active()
                        .is_some_and(|tab| tab.view == *view && tab.path == path)
                }) else {
                    return;
                };
                let editor = view.read(cx);
                if s.session.closing.is_some()
                    || s.overlay.modal.is_some()
                    || editor.is_composing(cx)
                {
                    return;
                }
                let asset = match result {
                    Ok(asset) => asset,
                    Err(err) => {
                        s.notify_error(K::ImageImportFailed, err, cx);
                        return;
                    }
                };
                let source = editor.snapshot();
                let clamp = |offset: usize| source.floor_char_boundary(offset.min(source.len()));
                let start = clamp(range.start);
                // An old selection no longer identifies text that may be replaced.
                let end = if editor.revision() == revision {
                    clamp(range.end)
                } else {
                    start
                };
                if !view.update(cx, |editor, cx| {
                    editor.insert_figure_snippet(
                        start..end,
                        &asset.snippet,
                        asset.caret_in_snippet,
                        w,
                        cx,
                    )
                }) {
                    s.notify_error(K::ImageImportFailed, "", cx);
                }
            },
        );
    }
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
mod tests {
    use super::{Editor, EditorAssetDrop, Workbench};
    use crate::shell::tests::{Temp, WORKFLOW, project_window};
    use gpui::{
        ClipboardItem, Entity, ExternalPaths, FileDropEvent, Focusable, Image, ImageFormat,
        MouseButton, TestAppContext, point, px,
    };
    use std::{fs, io::Cursor};
    use typeditor_editor::view::AssetDropSource;
    use typeditor_sidebar::panels::FileScope;

    fn active_editor(app: &TestAppContext, shell: &Entity<Workbench>) -> Editor {
        app.read(|cx| shell.read(cx).editor().expect("active editor"))
    }

    #[test]
    fn external_image_drop_archives_at_submit_and_undoes_in_one_edit() {
        let _lane = WORKFLOW.lock();
        let original = "First line\n第二行\n";
        let (project, app, mut visual, shell) = project_window(original);
        let editor = active_editor(&app, &shell);
        let external = Temp::new();
        let path = external.0.join("photo.svg");
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1" height="1"/>"#;
        fs::write(&path, svg).expect("external image");
        let viewport = visual
            .debug_bounds("editor-viewport")
            .expect("editor viewport");
        let enter = viewport.origin + point(px(48.), px(8.));
        let submit = viewport.center();
        let at = app.read(|cx| {
            let editor = editor.read(cx);
            let at = editor.drop_offset_for_point(submit);
            assert_ne!(editor.drop_offset_for_point(enter), at);
            at
        });
        visual.simulate_event(FileDropEvent::Entered {
            position: enter,
            paths: ExternalPaths([path].into_iter().collect()),
        });
        visual.simulate_event(FileDropEvent::Submit { position: submit });
        visual.run_until_parked();

        assert_eq!(
            fs::read(project.0.join("assets/photo.svg")).expect("archived image"),
            svg
        );
        app.read(|cx| {
            let view = editor.read(cx);
            let text = view.snapshot().to_string();
            assert_eq!(&text[..at], &original[..at]);
            assert!(text[at..].starts_with("#figure(\n  image(\"assets/photo.svg\")"));
            assert!(text.ends_with(&original[at..]));
            let caret = text.find("caption: [").expect("figure caption") + "caption: [".len();
            let selection = view.selection();
            assert_eq!(selection.anchor_utf8, caret);
            assert_eq!(selection.head_utf8, caret);
            assert_eq!(&text[caret..caret + 1], "]");
        });
        visual.simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd-z"
        } else {
            "ctrl-z"
        });
        visual.run_until_parked();
        app.read(|cx| assert_eq!(editor.read(cx).snapshot(), original));
        app.quit();
    }

    #[test]
    fn clipboard_bmp_inserts_a_decodable_png() {
        let _lane = WORKFLOW.lock();
        let (project, app, mut visual, shell) = project_window("Replace me");
        let editor = active_editor(&app, &shell);
        let pixel = image::Rgb([12, 34, 56]);
        let mut bmp = Cursor::new(Vec::new());
        image::RgbImage::from_pixel(1, 1, pixel)
            .write_to(&mut bmp, image::ImageFormat::Bmp)
            .expect("encode BMP fixture");
        let clipboard_image = Image::from_bytes(ImageFormat::Bmp, bmp.into_inner());
        visual.update(|w, cx| {
            cx.write_to_clipboard(ClipboardItem::new_image(&clipboard_image));
            editor.update(cx, |view, cx| view.select_range(0..10, w, cx));
        });
        visual.simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd-v"
        } else {
            "ctrl-v"
        });
        visual.run_until_parked();

        let path = fs::read_dir(project.0.join("assets"))
            .expect("image destination")
            .next()
            .expect("clipboard image")
            .expect("asset entry")
            .path();
        assert_eq!(path.extension(), Some(std::ffi::OsStr::new("png")));
        assert_eq!(
            image::open(&path)
                .expect("decodable PNG")
                .to_rgb8()
                .get_pixel(0, 0),
            &pixel
        );
        let filename = path.file_name().expect("filename").to_string_lossy();
        app.read(|cx| {
            let text = editor.read(cx).snapshot().to_string();
            assert!(text.contains(&format!("image(\"assets/{filename}\")")));
            assert!(!text.contains("Replace me"));
        });
        app.quit();
    }

    #[test]
    fn dragging_a_workspace_asset_into_a_nested_document_does_not_copy_it() {
        let _lane = WORKFLOW.lock();
        let (project, app, mut visual, shell) = project_window("Main");
        let assets = project.0.join("assets");
        fs::create_dir(&assets).expect("assets directory");
        image::RgbImage::new(1, 1)
            .save(assets.join("pic.png"))
            .expect("PNG fixture");
        let document = project.0.join("src/chapter.typ");
        visual.update(|w, cx| {
            shell.update(cx, |s, cx| {
                s.change_scope(FileScope::ProjectFiles, cx);
                s.refresh_files(w, cx);
                s.navigate(document.clone(), None, w, cx);
            });
        });
        visual.run_until_parked();
        app.read(|cx| assert_eq!(shell.read(cx).active().expect("nested tab").path, document));
        let editor = active_editor(&app, &shell);
        let disclosure = visual
            .debug_bounds("disclose-assets")
            .expect("assets folder");
        visual.simulate_click(disclosure.center(), Default::default());
        visual.run_until_parked();
        let file = visual
            .debug_bounds("tree-file-pic.png")
            .expect("image row")
            .center();
        let target = visual
            .debug_bounds("editor-viewport")
            .expect("editor viewport")
            .center();
        visual.simulate_mouse_down(file, MouseButton::Left, Default::default());
        for position in [file + point(px(30.), px(0.)), target] {
            visual.simulate_mouse_move(position, MouseButton::Left, Default::default());
        }
        visual.simulate_mouse_up(target, MouseButton::Left, Default::default());
        visual.run_until_parked();

        app.read(|cx| {
            let text = editor.read(cx).snapshot().to_string();
            assert!(text.contains("image(\"../assets/pic.png\")"));
        });
        let files = fs::read_dir(assets)
            .expect("assets directory")
            .collect::<std::io::Result<Vec<_>>>()
            .expect("asset entries");
        assert_eq!(files.len(), 1);
        app.quit();
    }

    #[test]
    fn a_stale_selection_becomes_a_utf8_safe_insertion() {
        let _lane = WORKFLOW.lock();
        let (project, app, mut visual, shell) = project_window("ABCDE");
        let editor = active_editor(&app, &shell);
        let assets = project.0.join("assets");
        fs::create_dir(&assets).expect("assets directory");
        let image = assets.join("pic.png");
        image::RgbImage::new(1, 1)
            .save(&image)
            .expect("PNG fixture");
        visual.update(|w, cx| {
            shell.update(cx, |s, cx| {
                s.import_assets(
                    &editor,
                    &EditorAssetDrop {
                        range: 1..4,
                        source: AssetDropSource::Paths(vec![image]),
                    },
                    w,
                    cx,
                );
            });
            editor.update(cx, |view, cx| {
                assert!(view.insert_text(Some(0..5), "界unrelated", w, cx));
            });
        });
        visual.run_until_parked();
        app.read(|cx| {
            let text = editor.read(cx).snapshot().to_string();
            assert!(text.starts_with("#figure("));
            assert!(text.ends_with("界unrelated"));
        });
        app.quit();
    }

    #[test]
    fn an_import_finishing_after_a_tab_switch_leaves_both_editors_untouched() {
        let _lane = WORKFLOW.lock();
        let (project, app, mut visual, shell) = project_window("Main");
        let main = active_editor(&app, &shell);
        visual.update(|w, cx| {
            shell.update(cx, |s, cx| {
                s.navigate(project.0.join("src/chapter.typ"), None, w, cx)
            });
        });
        visual.run_until_parked();
        let chapter = active_editor(&app, &shell);
        assert_ne!(main, chapter);
        let external = Temp::new();
        let image = external.0.join("pic.png");
        image::RgbImage::new(1, 1)
            .save(&image)
            .expect("PNG fixture");
        visual.update(|w, cx| {
            shell.update(cx, |s, cx| {
                let chapter_id = s.active().expect("chapter tab").id;
                let main_id = s
                    .session
                    .tabs
                    .iter()
                    .find(|tab| tab.view == main)
                    .expect("main tab")
                    .id;
                s.activate(main_id, w, cx);
                s.import_assets(
                    &main,
                    &EditorAssetDrop {
                        range: 0..4,
                        source: AssetDropSource::Paths(vec![image]),
                    },
                    w,
                    cx,
                );
                s.activate(chapter_id, w, cx);
            });
        });
        visual.run_until_parked();
        assert!(project.0.join("assets/pic.png").is_file());
        visual.update(|w, cx| {
            assert_eq!(main.read(cx).snapshot(), "Main");
            assert_eq!(chapter.read(cx).snapshot(), "= Nested");
            assert!(chapter.focus_handle(cx).is_focused(w));
        });
        app.quit();
    }
}
