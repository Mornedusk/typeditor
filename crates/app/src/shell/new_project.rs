use super::*;
use typeditor_core::vfs::{
    UniverseError, UniverseTemplate, canonical_root, create_empty_project,
    fetch_universe_templates, init_universe_template, load_cached_universe_templates,
    validate_project_name,
};
use typeditor_sidebar::panels::PackagePaths;

mod ui;

struct Catalog {
    templates: Vec<UniverseTemplate>,
    search_text: Vec<String>,
}

impl Catalog {
    fn new(templates: Vec<UniverseTemplate>) -> Self {
        let search_text = templates
            .iter()
            .map(|template| {
                std::iter::once(&template.name)
                    .chain(template.description.iter())
                    .chain(&template.authors)
                    .chain(&template.categories)
                    .chain(&template.disciplines)
                    .map(|field| field.to_lowercase())
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .collect();
        Self {
            templates,
            search_text,
        }
    }
}

pub(super) struct Wizard {
    name: Entity<InputState>,
    location: Entity<InputState>,
    search: Entity<InputState>,
    templates: Vec<UniverseTemplate>,
    selected: Option<UniverseTemplate>,
    loading: bool,
    offline: bool,
    creating: bool,
    error: Option<String>,
    location_valid: bool,
    search_text: Vec<String>,
    matches: Vec<usize>,
    location_revision: u64,
    checked_location: Option<SharedString>,
    picking_location: bool,
    _inputs: Vec<Subscription>,
}

impl Wizard {
    fn target(&self, cx: &App) -> Option<PathBuf> {
        let name = self.name.read(cx).value();
        let valid_name = validate_project_name(&name).ok()?;
        let location = self.location.read(cx).value();
        project_parent(&location).map(|parent| parent.join(valid_name))
    }

    fn can_create(&self, cx: &App) -> bool {
        !self.creating
            && !self.picking_location
            && self.location_valid
            && self.checked_location.as_ref() == Some(&self.location.read(cx).value())
            && !self.name.read(cx).is_composing()
            && !self.location.read(cx).is_composing()
            && self.target(cx).is_some()
    }

    fn filtered(&self, _cx: &App) -> &[usize] {
        &self.matches
    }

    fn filter(&mut self, cx: &App) {
        let query = self.search.read(cx).value().to_lowercase();
        self.matches.clear();
        self.matches.extend(
            self.search_text
                .iter()
                .enumerate()
                .filter(|(index, text)| {
                    self.selected.as_ref() == self.templates.get(*index)
                        || query.split_whitespace().all(|term| text.contains(term))
                })
                .map(|(index, _)| index),
        );
    }

    fn replace_catalog(&mut self, catalog: Catalog, cx: &mut Cx) {
        let selected = self.selected.as_ref().and_then(|selected| {
            catalog
                .templates
                .iter()
                .find(|item| item.name == selected.name && item.version == selected.version)
        });
        if self.creating && selected != self.selected.as_ref() {
            retire(catalog, cx);
            return;
        }
        self.selected = selected.cloned();
        let old_templates = std::mem::replace(&mut self.templates, catalog.templates);
        let old_text = std::mem::replace(&mut self.search_text, catalog.search_text);
        retire((old_templates, old_text), cx);
        self.filter(cx);
    }
}

impl Workbench {
    fn new_project_in_workspace(&self) -> bool {
        self.session.project.is_some()
            || self.session.folder.is_some()
            || !self.session.media.is_empty()
    }

    fn wizard_visible(&self) -> bool {
        matches!(self.overlay.modal, Some(Modal::NewProject))
            || (self.overlay.modal.is_none()
                && !self.new_project_in_workspace()
                && self.home.tab == K::WelcomeNewProject)
    }

    fn wizard_mut(&mut self, id: EntityId) -> Option<&mut Wizard> {
        self.home
            .wizard
            .as_mut()
            .filter(|wizard| wizard.name.entity_id() == id)
    }

    pub(super) fn begin_new_project(&mut self, w: &mut Window, cx: &mut Cx) {
        if self.wizard_visible()
            && let Some(wizard) = &self.home.wizard
        {
            w.focus(&wizard.name.focus_handle(cx), cx);
            return;
        }
        let name = cx.new(|cx| InputState::new(w, cx));
        let location = cx.new(|cx| InputState::new(w, cx));
        let search = cx.new(|cx| InputState::new(w, cx).placeholder(self.t(K::SearchTemplates)));
        let id = name.entity_id();
        let inputs = vec![
            cx.subscribe_in(&name, w, move |s, input, event, w, cx| match event {
                InputEvent::Change => {
                    if let Some(wizard) = s.wizard_mut(id) {
                        wizard.error = None;
                        cx.notify();
                    }
                }
                InputEvent::PressEnter {
                    secondary: false,
                    shift: false,
                } if s.wizard_mut(id).is_some() && !input.read(cx).is_composing() => {
                    s.create_project(w, cx);
                }
                _ => {}
            }),
            cx.subscribe_in(&location, w, move |s, input, event, w, cx| match event {
                InputEvent::Change => s.validate_project_location(id, w, cx),
                InputEvent::PressEnter {
                    secondary: false,
                    shift: false,
                } if s.wizard_mut(id).is_some() && !input.read(cx).is_composing() => {
                    s.create_project(w, cx);
                }
                _ => {}
            }),
            cx.subscribe(&search, move |s, _, event, cx| {
                if matches!(event, InputEvent::Change)
                    && let Some(wizard) = s.wizard_mut(id)
                {
                    wizard.filter(cx);
                    cx.notify();
                }
            }),
        ];
        self.home.wizard = Some(Wizard {
            name: name.clone(),
            location,
            search,
            templates: Vec::new(),
            selected: None,
            loading: false,
            offline: false,
            creating: self.home.creating_project,
            error: None,
            location_valid: false,
            search_text: Vec::new(),
            matches: Vec::new(),
            location_revision: 0,
            checked_location: None,
            picking_location: false,
            _inputs: inputs,
        });
        if self.new_project_in_workspace() {
            self.show(Modal::NewProject, w, cx);
        } else {
            if self.overlay.modal.is_some() {
                self.dismiss(w, cx);
            }
            self.dismiss_menu(w, cx);
            self.home.tab = K::WelcomeNewProject;
        }
        w.focus(&name.focus_handle(cx), cx);
        self.refresh_templates(w, cx);
        cx.notify();
    }

    fn validate_project_location(&mut self, id: EntityId, w: &Window, cx: &mut Cx) {
        let Some(wizard) = self.wizard_mut(id) else {
            return;
        };
        wizard.location_revision += 1;
        wizard.location_valid = false;
        wizard.checked_location = None;
        wizard.error = None;
        let revision = wizard.location_revision;
        let value = wizard.location.read(cx).value();
        cx.notify();
        if project_parent(&value).is_none() {
            return;
        }
        work(
            w,
            cx,
            move || {
                let valid = project_parent(&value).is_some_and(Path::is_dir);
                (value, valid)
            },
            move |s, (value, valid), _, cx| {
                if let Some(wizard) = s.wizard_mut(id)
                    && wizard.location_revision == revision
                    && wizard.location.read(cx).value() == value
                {
                    wizard.location_valid = valid;
                    wizard.checked_location = Some(value);
                    cx.notify();
                }
            },
        );
    }

    pub(super) fn browse_project_location(&mut self, w: &mut Window, cx: &mut Cx) {
        if !self.wizard_visible() {
            return;
        }
        let Some(wizard) = self
            .home
            .wizard
            .as_mut()
            .filter(|wizard| !wizard.creating && !wizard.picking_location)
        else {
            return;
        };
        let id = wizard.name.entity_id();
        wizard.picking_location = true;
        let revision = wizard.location_revision;
        let value = wizard.location.read(cx).value();
        let initial = value.clone();
        let title = self.t(K::ProjectLocation);
        cx.notify();
        work(
            w,
            cx,
            move || {
                let mut dialog = rfd::FileDialog::new().set_title(title);
                if let Some(parent) = project_parent(&initial).filter(|path| path.is_dir()) {
                    dialog = dialog.set_directory(parent);
                }
                dialog.pick_folder()
            },
            move |s, path, w, cx| {
                let visible = s.wizard_visible();
                let Some(wizard) = s.wizard_mut(id) else {
                    return;
                };
                wizard.picking_location = false;
                cx.notify();
                if visible
                    && let Some(path) = path
                    && wizard.location_revision == revision
                    && wizard.location.read(cx).value() == value
                {
                    wizard.location.update(cx, |input, cx| {
                        input.set_value(path.to_string_lossy().into_owned(), w, cx);
                    });
                    s.validate_project_location(id, w, cx);
                }
            },
        );
    }

    pub(super) fn refresh_templates(&mut self, w: &mut Window, cx: &mut Cx) {
        if !self.wizard_visible() {
            return;
        }
        let Some(wizard) = self.home.wizard.as_mut().filter(|wizard| !wizard.loading) else {
            return;
        };
        let id = wizard.name.entity_id();
        wizard.loading = true;
        let cache = self.settings.packages().cache;
        let local = cache.clone();
        work(
            w,
            cx,
            move || {
                Catalog::new(
                    local
                        .as_deref()
                        .map(load_cached_universe_templates)
                        .unwrap_or_default(),
                )
            },
            move |s, cached, w, cx| {
                let Some(wizard) = s.wizard_mut(id) else {
                    retire(cached, cx);
                    return;
                };
                if !cached.templates.is_empty() {
                    wizard.replace_catalog(cached, cx);
                }
                let Some(cache) = cache.filter(|_| !cfg!(test)) else {
                    wizard.loading = false;
                    wizard.offline = true;
                    cx.notify();
                    return;
                };
                cx.notify();
                work(
                    w,
                    cx,
                    move || fetch_universe_templates(&cache).map(Catalog::new),
                    move |s, result, _, cx| {
                        let Some(wizard) = s.wizard_mut(id) else {
                            retire(result, cx);
                            return;
                        };
                        wizard.loading = false;
                        wizard.offline = result.is_err();
                        match result {
                            Ok(catalog) => wizard.replace_catalog(catalog, cx),
                            Err(error) => {
                                tracing::debug!(%error, "could not refresh Universe templates")
                            }
                        }
                        cx.notify();
                    },
                );
            },
        );
        cx.notify();
    }

    pub(super) fn select_template(&mut self, index: Option<usize>, cx: &mut Cx) {
        if !self.wizard_visible() {
            return;
        }
        let Some(wizard) = self.home.wizard.as_mut().filter(|wizard| !wizard.creating) else {
            return;
        };
        wizard.selected = match index {
            Some(index) => {
                let Some(template) = wizard.templates.get(index) else {
                    return;
                };
                Some(template.clone())
            }
            None => None,
        };
        wizard.error = None;
        wizard.filter(cx);
        cx.notify();
    }

    fn project_creation_blocker(&self, cx: &App) -> Option<K> {
        if self.session.export.busy() {
            Some(K::ExportWriting)
        } else if self
            .session
            .tabs
            .iter()
            .any(|tab| tab.dirty(cx) || tab.conflict || tab.view.read(cx).is_composing(cx))
        {
            Some(K::SaveChanges)
        } else if self.session.loading || self.session.closing.is_some() {
            Some(K::FileChanged)
        } else {
            None
        }
    }

    pub(super) fn create_project(&mut self, w: &mut Window, cx: &mut Cx) {
        if self.home.creating_project || !self.wizard_visible() {
            return;
        }
        let Some(wizard) = self
            .home
            .wizard
            .as_ref()
            .filter(|wizard| wizard.can_create(cx))
        else {
            return;
        };
        let id = wizard.name.entity_id();
        let location = wizard.location.read(cx).value();
        let Some(parent) = project_parent(&location).map(Path::to_owned) else {
            return;
        };
        let name = wizard.name.read(cx).value().trim().to_owned();
        let selected = wizard.selected.clone();
        let blocked = self.project_creation_blocker(cx).map(|key| self.t(key));
        let Some(wizard) = self.wizard_mut(id) else {
            return;
        };
        wizard.error = blocked;
        cx.notify();
        if wizard.error.is_some() {
            return;
        }
        wizard.creating = true;
        self.home.creating_project = true;
        let navigation = (self.nav.nav_serial, self.session.generation);
        let paths = self.settings.packages();
        work(
            w,
            cx,
            move || scaffold_project(&parent, &name, selected.as_ref(), paths),
            move |s, result, w, cx| s.finish_new_project(id, navigation, result, w, cx),
        );
    }

    fn finish_new_project(
        &mut self,
        id: EntityId,
        navigation: (u64, u64),
        result: Result<ProjectConfig, UniverseError>,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        self.home.creating_project = false;
        if let Some(wizard) = &mut self.home.wizard {
            wizard.creating = false;
        }
        cx.notify();
        if navigation != (self.nav.nav_serial, self.session.generation)
            || !self.wizard_visible()
            || self.wizard_mut(id).is_none()
        {
            return;
        }
        let error = match result {
            Ok(config) => {
                if let Some(blocker) = self.project_creation_blocker(cx) {
                    format!(
                        "{}\n{} {}",
                        self.t(blocker),
                        self.t(K::ProjectLocation),
                        config.root.display()
                    )
                } else {
                    if matches!(self.overlay.modal, Some(Modal::NewProject)) {
                        self.dismiss(w, cx);
                    }
                    if self.home.tab == K::WelcomeNewProject {
                        self.home.tab = K::WelcomeProjects;
                    }
                    self.home.wizard = None;
                    self.open_request(launch::Open::Exact(config), w, cx);
                    return;
                }
            }
            Err(UniverseError::DirectoryNotEmpty(path)) => {
                format!("{}\n{}", self.t(K::ProjectNotEmpty), path.display())
            }
            Err(error) => format!("{}\n{error}", self.t(K::CreateProjectFailed)),
        };
        if let Some(wizard) = self.wizard_mut(id) {
            wizard.error = Some(error);
        }
    }
}

fn project_parent(value: &str) -> Option<&Path> {
    (!value.trim().is_empty()).then(|| Path::new(value))
}

fn scaffold_project(
    parent: &Path,
    name: &str,
    selected: Option<&UniverseTemplate>,
    paths: PackagePaths,
) -> Result<ProjectConfig, UniverseError> {
    let parent = canonical_root(parent)?;
    let root = parent.join(validate_project_name(name)?);
    let entry = match selected {
        Some(template) => init_universe_template(&parent, name, template, paths.data, paths.cache)?,
        None => create_empty_project(&parent, name)?,
    };
    let main = entry.strip_prefix(&root).map_err(std::io::Error::other)?;
    Ok(ProjectConfig::new(root, main))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::tests::Temp;
    use std::fs;
    use std::prelude::v1::test;

    const INDEX: &str = r#"[
        {
            "name":"paper", "version":"1.0.0", "description":"Article layout",
            "authors":["Ada"], "categories":["journal"], "disciplines":["Physics"],
            "template":{"path":"template","entrypoint":"chapters/main.typ"}
        }
    ]"#;

    #[test]
    fn scaffolding_keeps_the_root_above_a_cached_template_entrypoint() {
        let dir = Temp::new();
        let cache = dir.0.join("cache");
        let package = cache.join("preview").join("paper").join("1.0.0");
        let source = package.join("template").join("chapters");
        fs::create_dir_all(&source).unwrap();
        fs::write(source.join("main.typ"), "Paper").unwrap();
        fs::write(cache.join("typeditor-preview-index.json"), INDEX).unwrap();
        let templates = load_cached_universe_templates(&cache);
        let paths = PackagePaths {
            data: Some(dir.0.join("data")),
            cache: Some(cache),
        };

        let config = scaffold_project(&dir.0, "paper", Some(&templates[0]), paths.clone()).unwrap();
        assert_eq!(config.root, dir.0.join("paper"));
        assert_eq!(config.main, Path::new("chapters").join("main.typ"));
        assert_eq!(
            fs::read_to_string(config.root.join(config.main)).unwrap(),
            "Paper"
        );
        assert!(matches!(
            scaffold_project(&dir.0, "paper", Some(&templates[0]), paths),
            Err(UniverseError::DirectoryNotEmpty(_))
        ));
    }

    #[cfg(feature = "desktop")]
    fn window(dir: &Temp) -> (TestAppContext, VisualTestContext, Entity<Workbench>) {
        let cache = dir.0.join("index");
        fs::create_dir(&cache).unwrap();
        fs::write(cache.join("typeditor-preview-index.json"), INDEX).unwrap();
        let settings: Settings = serde_json::from_value(serde_json::json!({
            "package_cache_path": cache,
            "lsp_enabled": false,
            "reduce_motion": true,
        }))
        .unwrap();
        crate::shell::tests::welcome_window(settings, size(px(1200.), px(840.)))
    }

    #[cfg(feature = "desktop")]
    #[test]
    fn offline_catalog_search_preserves_visible_selection_until_its_version_disappears() {
        let _lane = crate::shell::tests::WORKFLOW.lock();
        let dir = Temp::new();
        let (app, mut visual, shell) = window(&dir);
        visual.update(|w, cx| shell.update(cx, |s, cx| s.begin_new_project(w, cx)));
        visual.run_until_parked();
        let search = visual.update(|w, cx| {
            let wizard = shell.read(cx).home.wizard.as_ref().unwrap();
            assert!(wizard.offline && !wizard.loading);
            assert!(wizard.name.focus_handle(cx).is_focused(w));
            wizard.search.clone()
        });
        for query in [
            "paper",
            "ARTICLE",
            "ada",
            "journal",
            "physics",
            "ada physics",
        ] {
            visual.update(|w, cx| search.update(cx, |input, cx| input.replace_all(query, w, cx)));
            visual.update(|_, cx| {
                assert_eq!(
                    shell.read(cx).home.wizard.as_ref().unwrap().filtered(cx),
                    &[0]
                );
            });
        }
        visual.update(|w, cx| search.update(cx, |input, cx| input.replace_all("unrelated", w, cx)));
        visual.update(|_, cx| {
            assert!(
                shell
                    .read(cx)
                    .home
                    .wizard
                    .as_ref()
                    .unwrap()
                    .filtered(cx)
                    .is_empty()
            );
        });
        visual.update(|w, cx| search.update(cx, |input, cx| input.replace_all("paper", w, cx)));
        visual.update(|w, cx| {
            shell.update(cx, |s, cx| s.select_template(Some(0), cx));
            search.update(cx, |input, cx| input.replace_all("unrelated", w, cx));
        });
        visual.update(|w, cx| {
            shell.update(cx, |s, cx| s.begin_new_project(w, cx));
            let wizard = shell.read(cx).home.wizard.as_ref().unwrap();
            assert_eq!(wizard.search, search);
            assert_eq!(wizard.filtered(cx), &[0]);
            assert_eq!(wizard.selected.as_ref().unwrap().version, "1.0.0");
            fs::write(
                dir.0.join("index").join("typeditor-preview-index.json"),
                INDEX.replace("1.0.0", "2.0.0"),
            )
            .unwrap();
            shell.update(cx, |s, cx| {
                s.refresh_templates(w, cx);
                s.home.wizard.as_mut().unwrap().creating = true;
            });
        });
        visual.run_until_parked();
        visual.update(|w, cx| {
            shell.update(cx, |s, cx| {
                let wizard = s.home.wizard.as_mut().unwrap();
                assert!(wizard.creating && wizard.offline && !wizard.loading);
                assert_eq!(wizard.selected.as_ref(), wizard.templates.first());
                assert_eq!(wizard.selected.as_ref().unwrap().version, "1.0.0");
                assert_eq!(wizard.filtered(cx), &[0]);
                wizard.creating = false;
                s.refresh_templates(w, cx);
            });
        });
        visual.run_until_parked();
        visual.update(|_, cx| {
            let wizard = shell.read(cx).home.wizard.as_ref().unwrap();
            assert!(wizard.offline && !wizard.loading);
            assert_eq!(wizard.templates[0].version, "2.0.0");
            assert!(wizard.selected.is_none() && wizard.filtered(cx).is_empty());
        });
        app.quit();
    }

    #[cfg(feature = "desktop")]
    #[test]
    fn latest_parent_validation_and_portable_name_control_empty_creation() {
        let _lane = crate::shell::tests::WORKFLOW.lock();
        let dir = Temp::new();
        let (app, mut visual, shell) = window(&dir);
        let (name, location) = visual.update(|w, cx| {
            shell.update(cx, |s, cx| s.begin_new_project(w, cx));
            let wizard = shell.read(cx).home.wizard.as_ref().unwrap();
            (wizard.name.clone(), wizard.location.clone())
        });
        visual.update(|w, cx| {
            name.update(cx, |input, cx| input.replace_all("CON", w, cx));
            location.update(cx, |input, cx| {
                input.replace_all(dir.0.to_string_lossy().into_owned(), w, cx);
            });
        });
        visual.run_until_parked();
        visual.update(|w, cx| {
            let wizard = shell.read(cx).home.wizard.as_ref().unwrap();
            assert!(wizard.location_valid && wizard.target(cx).is_none() && !wizard.can_create(cx));
            name.update(cx, |input, cx| input.replace_all("empty", w, cx));
            location.update(cx, |input, cx| {
                input.replace_all(dir.0.join("absent").to_string_lossy().into_owned(), w, cx);
            });
        });
        visual.run_until_parked();
        visual.update(|w, cx| {
            let wizard = shell.read(cx).home.wizard.as_ref().unwrap();
            assert!(!wizard.location_valid && !wizard.can_create(cx));
            assert_eq!(wizard.target(cx), Some(dir.0.join("absent").join("empty")));
            location.update(cx, |input, cx| {
                input.replace_all(
                    dir.0.join("other-absent").to_string_lossy().into_owned(),
                    w,
                    cx,
                );
            });
        });
        visual.update(|w, cx| {
            location.update(cx, |input, cx| {
                input.replace_all(dir.0.to_string_lossy().into_owned(), w, cx);
            });
            shell.update(cx, |s, cx| s.show(Modal::About, w, cx));
        });
        visual.run_until_parked();
        visual.update(|w, cx| {
            shell.update(cx, |s, cx| {
                s.dismiss(w, cx);
                let wizard = s.home.wizard.as_ref().unwrap();
                assert_eq!(wizard.target(cx), Some(dir.0.join("empty")));
                assert!(wizard.can_create(cx));
                w.focus(&location.focus_handle(cx), cx);
            });
        });
        visual.simulate_keystrokes("enter");
        visual.run_until_parked();
        visual.update(|_, cx| {
            let s = shell.read(cx);
            let project = s.session.project.as_ref().expect("empty project opened");
            assert_eq!(project.root(), dir.0.join("empty"));
            assert_eq!(project.main(), Path::new("main.typ"));
        });
        assert_eq!(
            fs::metadata(dir.0.join("empty").join("main.typ"))
                .unwrap()
                .len(),
            0
        );
        app.quit();
    }

    #[cfg(feature = "desktop")]
    #[test]
    fn reopening_wizard_cannot_replay_a_discarded_creation_response() {
        let _lane = crate::shell::tests::WORKFLOW.lock();
        let dir = Temp::new();
        let (app, mut visual, shell) = window(&dir);
        visual.update(|w, cx| {
            shell.update(cx, |s, cx| s.begin_new_project(w, cx));
            let wizard = shell.read(cx).home.wizard.as_ref().unwrap();
            let name = wizard.name.clone();
            let location = wizard.location.clone();
            name.update(cx, |input, cx| input.replace_all("discarded", w, cx));
            location.update(cx, |input, cx| {
                input.replace_all(dir.0.to_string_lossy().into_owned(), w, cx);
            });
        });
        visual.run_until_parked();
        visual.update(|w, cx| {
            shell.update(cx, |s, cx| {
                assert!(s.home.wizard.as_ref().unwrap().can_create(cx));
                s.create_project(w, cx);
                s.home_action(K::WelcomeProjects, w, cx);
                s.begin_new_project(w, cx);
                assert!(s.home.wizard.as_ref().unwrap().creating);
                s.create_project(w, cx);
            });
        });
        visual.run_until_parked();
        visual.update(|_, cx| {
            let s = shell.read(cx);
            let wizard = s.home.wizard.as_ref().unwrap();
            assert!(!wizard.creating && wizard.error.is_none());
            assert!(s.session.project.is_none() && !s.session.loading);
            assert_eq!(s.home.tab, K::WelcomeNewProject);
        });
        assert!(dir.0.join("discarded").join("main.typ").is_file());
        app.quit();
    }
}
