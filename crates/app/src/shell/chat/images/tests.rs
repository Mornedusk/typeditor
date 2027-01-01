use super::*;
use crate::shell::tests::{WORKFLOW, project_window};
use ::image::{DynamicImage, Rgba};
use gpui_component::input::Paste;
use std::{cell::Cell, fs, io::Cursor, rc::Rc};
use typeditor_ai::{SessionCapabilities, SessionCommand, SessionEvent};

fn bytes(format: ::image::ImageFormat, width: u32, height: u32) -> Vec<u8> {
    let rgba = RgbaImage::from_pixel(width, height, Rgba([210, 30, 70, 255]));
    let rgba = DynamicImage::ImageRgba8(rgba);
    let image = if format == ::image::ImageFormat::Jpeg {
        DynamicImage::ImageRgb8(rgba.into_rgb8())
    } else {
        rgba
    };
    let mut output = Cursor::new(Vec::new());
    image.write_to(&mut output, format).unwrap();
    output.into_inner()
}

fn clipboard(format: gpui::ImageFormat, bytes: Vec<u8>) -> ClipboardItem {
    ClipboardItem::new_image(&gpui::Image::from_bytes(format, bytes))
}

fn connected(id: &str) -> SessionEvent {
    SessionEvent::Connected {
        session_id: id.to_owned(),
        agent_name: "Image harness".into(),
        capabilities: SessionCapabilities {
            supports_images: true,
            supports_resume_session: true,
            supports_cancel: true,
            supports_steer: true,
            ..Default::default()
        },
    }
}

#[::core::prelude::v1::test]
fn chat_image_clipboard_drop_send_zoom_and_retirement() {
    let _lane = WORKFLOW.lock();
    let (temp, app, mut v, shell) = project_window("Images");
    let png = bytes(::image::ImageFormat::Png, 192, 112);
    let path = temp.0.join("attachment.PNG");
    fs::write(&path, &png).unwrap();
    assert!(image_path(&path));
    assert!(!image_path(&temp.0.join("main.typ")));

    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.assistant.open = true;
            s.test_live(w, cx);
            w.focus(&s.assistant.draft.focus_handle(cx), cx);
            cx.notify();
        });
    });
    v.run_until_parked();
    v.update(|_, cx| cx.write_to_clipboard(clipboard(gpui::ImageFormat::Png, png.clone())));
    v.dispatch_action(Paste);
    v.run_until_parked();
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            assert!(s.assistant.chat.images.draft.is_empty());
            assert!(matches!(s.overlay.notice, Some(K::ChatImagesUnsupported)));
            s.consume(connected("session"), w, cx);
        });
    });
    v.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string("text".into())));
    v.dispatch_action(Paste);
    v.run_until_parked();
    v.update(|_, cx| assert_eq!(shell.read(cx).assistant.draft.read(cx).value(), "text"));

    v.update(|_, cx| cx.write_to_clipboard(clipboard(gpui::ImageFormat::Png, png.clone())));
    v.dispatch_action(Paste);
    v.run_until_parked();
    let cache = v.update(|_, cx| {
        let state = &shell.read(cx).assistant.chat.images;
        assert!(!state.loading());
        assert_eq!(state.draft.len(), 1);
        let photo = &state.draft[0];
        assert_eq!(photo.attachment().bytes, png);
        assert!(photo.attachment().local_path.is_none());
        Arc::downgrade(&state.textures[&photo.id])
    });
    let chip = v.debug_bounds("chat-draft-image-0").unwrap();
    v.simulate_click(chip.center(), Default::default());
    v.run_until_parked();
    let zoom = v.update(|_, cx| {
        let lightbox = shell
            .read(cx)
            .assistant
            .chat
            .images
            .lightbox
            .as_ref()
            .unwrap();
        let texture = lightbox.texture.as_ref().unwrap();
        assert_eq!(texture.size(0).width.0, 192);
        Arc::downgrade(texture)
    });
    let close = v.debug_bounds("chat-image-close").unwrap();
    v.simulate_click(close.center(), Default::default());
    v.run_until_parked();
    assert!(zoom.upgrade().is_none());

    let chip = v.debug_bounds("chat-draft-image-0").unwrap();
    v.simulate_mouse_move(chip.center(), None, Default::default());
    v.run_until_parked();
    let remove = v.debug_bounds("chat-remove-image-0").unwrap();
    v.simulate_click(remove.center(), Default::default());
    v.run_until_parked();
    assert!(cache.upgrade().is_none());

    let target = v.debug_bounds("assistant-composer").unwrap().center();
    v.simulate_event(FileDropEvent::Entered {
        position: target,
        paths: ExternalPaths(vec![path].into()),
    });
    v.simulate_event(FileDropEvent::Pending { position: target });
    v.simulate_event(FileDropEvent::Submit { position: target });
    v.run_until_parked();
    let (photo, before_hide) = v.update(|_, cx| {
        let images = &shell.read(cx).assistant.chat.images;
        assert_eq!(images.draft.len(), 1);
        let photo = &images.draft[0];
        assert_eq!(photo.attachment().name.as_deref(), Some("attachment.PNG"));
        (photo.id, Arc::downgrade(&images.textures[&photo.id]))
    });
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.assistant.open = false;
            s.sync_chat_images(w, cx);
            assert!(s.assistant.chat.images.textures.is_empty());
            s.assistant.open = true;
            s.sync_chat_images(w, cx);
            assert!(s.assistant.chat.images.textures.contains_key(&photo));
        });
    });
    v.run_until_parked();
    assert!(before_hide.upgrade().is_none());

    v.update(|w, cx| shell.update(cx, |s, cx| s.submit_prompt(false, w, cx)));
    v.run_until_parked();
    let issued = v.update(|_, cx| {
        let s = shell.read(cx);
        assert!(s.assistant.chat.images.draft.is_empty());
        assert_eq!(s.assistant.chat.messages[0].images.len(), 1);
        s.live
            .test_commands
            .as_ref()
            .unwrap()
            .try_iter()
            .find_map(|cmd| {
                if let SessionCommand::SendPrompt { prompt, images, .. } = cmd {
                    Some((prompt, images))
                } else {
                    None
                }
            })
            .unwrap()
    });
    assert_eq!(issued.0, "text");
    assert_eq!(issued.1.len(), 1);
    assert_eq!(issued.1[0].bytes, png);

    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.consume(
                SessionEvent::TurnStarted {
                    turn_id: Some("active".into()),
                },
                w,
                cx,
            );
            s.consume(SessionEvent::TextDelta("Working".into()), w, cx);
            assert!(s.can_steer());
            s.assistant.draft.update(cx, |d, cx| d.focus(w, cx));
        });
    });
    v.run_until_parked();
    assert!(v.debug_bounds("stop-chat").is_none());
    v.update(|_, cx| cx.write_to_clipboard(clipboard(gpui::ImageFormat::Png, png.clone())));
    v.dispatch_action(Paste);
    v.run_until_parked();
    assert!(v.debug_bounds("stop-chat").is_some());
    v.simulate_keystrokes("enter");
    v.run_until_parked();
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            assert!(matches!(
                s.live.test_commands.as_ref().unwrap().try_recv(),
                Ok(SessionCommand::SteerTurn { prompt, images, .. })
                    if prompt.is_empty() && images.len() == 1 && images[0].bytes == png
            ));
            s.consume(
                SessionEvent::SteerAccepted {
                    turn_id: "active".into(),
                },
                w,
                cx,
            );
            assert!(
                s.assistant.chat.messages[0]
                    .segments
                    .iter()
                    .any(|segment| matches!(
                        segment,
                        TurnSegment::Steer { images, .. } if images.len() == 1
                    ))
            );
        });
    });
    v.run_until_parked();
    assert!(v.debug_bounds("stop-chat").is_none());

    let transcript_texture =
        v.update(|_, cx| Arc::downgrade(&shell.read(cx).assistant.chat.images.textures[&photo]));
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.live.switching = true;
            s.consume(connected("second"), w, cx);
            assert!(s.assistant.chat.images.textures.is_empty());
            assert!(s.assistant.chat.images.draft.is_empty());
        });
    });
    v.run_until_parked();
    assert!(transcript_texture.upgrade().is_none());

    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.paste_chat_images(&clipboard(gpui::ImageFormat::Png, png.clone()), w, cx);
            assert!(s.assistant.chat.images.loading());
            s.reset_chat(w, cx);
            assert!(!s.assistant.chat.images.loading());
        });
    });
    v.run_until_parked();
    v.update(|_, cx| {
        let images = &shell.read(cx).assistant.chat.images;
        assert!(images.draft.is_empty());
        assert!(images.textures.is_empty());
    });
    app.quit();
}

#[::core::prelude::v1::test]
fn workbench_release_retires_mounted_chat_textures() {
    let _lane = WORKFLOW.lock();
    let (_temp, app, mut v, shell) = project_window("Images");
    let png = bytes(::image::ImageFormat::Png, 192, 112);
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.assistant.open = true;
            s.test_live(w, cx);
            s.consume(connected("session"), w, cx);
            assert!(s.paste_chat_images(&clipboard(gpui::ImageFormat::Png, png), w, cx));
            cx.notify();
        });
    });
    v.run_until_parked();
    let released = v.update(|_, cx| {
        let state = &shell.read(cx).assistant.chat.images;
        assert_eq!(state.draft.len(), 1);
        assert_eq!(state.textures.len(), 1);
        Arc::downgrade(&state.textures[&state.draft[0].id])
    });
    let retired_on_release = Rc::new(Cell::new(false));
    let _release = app.update(|cx| {
        let retired_on_release = retired_on_release.clone();
        cx.observe_release(&shell, move |s, _| {
            assert!(s.assistant.chat.images.textures.is_empty());
            retired_on_release.set(true);
        })
    });
    v.update(|w, _| w.remove_window());
    // GPUI drains released entities at the end of an app update.
    app.update(move |_| drop(shell));
    app.run_until_parked();
    assert!(retired_on_release.get());
    assert!(released.upgrade().is_none());
}

#[::core::prelude::v1::test]
fn chat_image_validation_reserves_slots_and_normalizes_clipboard_formats() {
    let _lane = WORKFLOW.lock();
    let (temp, _app, mut v, shell) = project_window("Images");
    let png = bytes(::image::ImageFormat::Png, 24, 24);
    let malformed = temp.0.join("fake.webp");
    fs::write(&malformed, b"not an image").unwrap();
    let oversize = temp.0.join("large.png");
    fs::File::create(&oversize)
        .unwrap()
        .set_len(MAX_BYTES as u64 + 1)
        .unwrap();
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.assistant.open = true;
            s.test_live(w, cx);
            s.consume(connected("session"), w, cx);
            s.attach_chat_images(vec![malformed], w, cx);
        });
    });
    v.run_until_parked();
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            assert!(s.assistant.chat.images.draft.is_empty());
            assert!(matches!(s.overlay.notice, Some(K::ChatInvalidImage)));
            s.attach_chat_images(vec![oversize], w, cx);
        });
    });
    v.run_until_parked();
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            assert!(s.assistant.chat.images.draft.is_empty());
            assert!(matches!(s.overlay.notice, Some(K::ChatImageLimit)));
            for (platform, format) in [
                (gpui::ImageFormat::Bmp, ::image::ImageFormat::Bmp),
                (gpui::ImageFormat::Tiff, ::image::ImageFormat::Tiff),
                (gpui::ImageFormat::Jpeg, ::image::ImageFormat::Jpeg),
                (gpui::ImageFormat::Webp, ::image::ImageFormat::WebP),
                (gpui::ImageFormat::Gif, ::image::ImageFormat::Gif),
            ] {
                assert!(s.paste_chat_images(&clipboard(platform, bytes(format, 8, 8)), w, cx));
            }
            for _ in 0..4 {
                assert!(s.paste_chat_images(
                    &clipboard(gpui::ImageFormat::Png, png.clone()),
                    w,
                    cx,
                ));
            }
            assert!(s.assistant.chat.images.loading());
            assert!(s.assistant.chat.images.draft.is_empty());
            assert!(!s.can_send_or_stop(cx));
            s.assistant
                .draft
                .update(cx, |d, cx| d.set_value("Keep this draft", w, cx));
            s.submit_prompt(false, w, cx);
            assert!(s.assistant.chat.messages.is_empty());
            assert_eq!(s.assistant.draft.read(cx).value(), "Keep this draft");
        });
    });
    v.run_until_parked();
    v.update(|_, cx| {
        let s = shell.read(cx);
        assert_eq!(s.assistant.chat.images.draft.len(), MAX_IMAGES);
        assert!(!s.assistant.chat.images.loading());
        assert!(matches!(s.overlay.notice, Some(K::ChatImageLimit)));
        for photo in &s.assistant.chat.images.draft {
            assert_eq!(photo.attachment().mime_type, "image/png");
            assert_eq!(
                ::image::guess_format(&photo.attachment().bytes).unwrap(),
                ::image::ImageFormat::Png
            );
        }
    });
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.live.snapshot.caps.supports_images = false;
            s.submit_prompt(false, w, cx);
            assert!(s.assistant.chat.messages.is_empty());
            assert_eq!(s.assistant.draft.read(cx).value(), "Keep this draft");
            assert_eq!(s.assistant.chat.images.draft.len(), MAX_IMAGES);
        });
    });
}
