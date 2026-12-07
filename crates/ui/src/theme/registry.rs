use crate::{Theme, ThemeColor, ThemeConfig, ThemeMode, ThemeSet, highlighter::HighlightTheme};
use anyhow::Result;
use gpui::{App, Global, SharedString, Task};
use notify::Watcher as _;
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{Arc, LazyLock},
    time::Duration,
};

const DEFAULT_THEME: &str = include_str!("./default-theme.json");
pub(crate) static DEFAULT_THEME_COLORS: LazyLock<
    HashMap<ThemeMode, (Arc<ThemeColor>, Arc<HighlightTheme>)>,
> = LazyLock::new(|| {
    let mut colors = HashMap::new();

    let themes: Vec<ThemeConfig> = serde_json::from_str::<ThemeSet>(DEFAULT_THEME)
        .expect("Failed to parse themes/default.json")
        .themes;

    for theme in themes {
        let mut theme_color = ThemeColor::default();
        theme_color.apply_config(&theme, &ThemeColor::default());
        let highlight_theme = HighlightTheme {
            name: theme.name.to_string(),
            appearance: theme.mode,
            style: theme.highlight.unwrap_or_default(),
        };

        colors.insert(
            theme.mode,
            (Arc::new(theme_color), Arc::new(highlight_theme)),
        );
    }

    colors
});

pub(super) fn init(cx: &mut App) {
    cx.set_global(ThemeRegistry::default());
    ThemeRegistry::global_mut(cx).init_default_themes();

    // Observe changes to the theme registry to apply changes to the active theme
    cx.observe_global::<ThemeRegistry>(|cx| {
        let mode = Theme::global(cx).mode;
        let light_theme = Theme::global(cx).light_theme.name.clone();
        let dark_theme = Theme::global(cx).dark_theme.name.clone();

        if let Some(theme) = ThemeRegistry::global(cx)
            .themes()
            .get(&light_theme)
            .cloned()
        {
            Theme::global_mut(cx).light_theme = theme;
        }
        if let Some(theme) = ThemeRegistry::global(cx).themes().get(&dark_theme).cloned() {
            Theme::global_mut(cx).dark_theme = theme;
        }

        let theme_name = if mode.is_dark() {
            dark_theme
        } else {
            light_theme
        };

        tracing::info!("Reload active theme: {:?}...", theme_name);
        Theme::change(mode, None, cx);
        cx.refresh_windows();
    })
    .detach();
}

#[derive(Default, Debug)]
pub struct ThemeRegistry {
    themes_dir: PathBuf,
    default_themes: HashMap<ThemeMode, Rc<ThemeConfig>>,
    themes: HashMap<SharedString, Rc<ThemeConfig>>,
    has_custom_themes: bool,
    loaded_snapshot: Option<Vec<u8>>,
    watch_task: Option<Task<()>>,
}

impl Global for ThemeRegistry {}

impl ThemeRegistry {
    pub fn global(cx: &App) -> &Self {
        cx.global::<Self>()
    }

    pub fn global_mut(cx: &mut App) -> &mut Self {
        cx.global_mut::<Self>()
    }

    /// Watch themes directory.
    ///
    /// And reload themes to trigger the `on_load` callback.
    pub fn watch_dir<F>(themes_dir: PathBuf, cx: &mut App, on_load: F) -> Result<()>
    where
        F: Fn(&mut App) + 'static,
    {
        let registry = Self::global_mut(cx);
        registry.themes_dir = themes_dir.clone();
        // Replacing the task cancels any old directory's pending apply.
        registry.watch_task.take();
        let task = cx.spawn(async move |cx| {
            let (tx, rx) = smol::channel::bounded(1);
            let watch_dir = themes_dir.clone();
            let watcher = smol::unblock(move || create_theme_watcher(&watch_dir, tx)).await;
            if let Err(error) = &watcher {
                tracing::error!(%error, "Failed to watch themes directory");
            }
            Self::load_and_apply(themes_dir.clone(), cx).await;
            _ = cx.update(on_load);
            if watcher.is_ok() {
                while next_theme_change(&rx, Duration::from_millis(150)).await {
                    Self::load_and_apply(themes_dir.clone(), cx).await;
                }
            }
            drop(watcher);
        });
        Self::global_mut(cx).watch_task = Some(task);

        Ok(())
    }

    /// Returns a reference to the map of themes (including default themes).
    pub fn themes(&self) -> &HashMap<SharedString, Rc<ThemeConfig>> {
        &self.themes
    }

    /// Find a theme by name (case-sensitive).
    pub fn get_by_name(&self, name: &str) -> Option<&Rc<ThemeConfig>> {
        self.themes.get(name)
    }

    /// Returns a sorted list of themes.
    pub fn sorted_themes(&self) -> Vec<&Rc<ThemeConfig>> {
        let mut themes = self.themes.values().collect::<Vec<_>>();
        // sort by is_default true first, then light first dark later, then by name case-insensitive
        themes.sort_by(|a, b| {
            b.is_default
                .cmp(&a.is_default)
                .then(a.mode.cmp(&b.mode))
                .then(a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        themes
    }

    /// Returns a reference to the map of default themes.
    pub fn default_themes(&self) -> &HashMap<ThemeMode, Rc<ThemeConfig>> {
        &self.default_themes
    }

    pub fn default_light_theme(&self) -> &Rc<ThemeConfig> {
        &self.default_themes[&ThemeMode::Light]
    }

    pub fn default_dark_theme(&self) -> &Rc<ThemeConfig> {
        &self.default_themes[&ThemeMode::Dark]
    }

    fn init_default_themes(&mut self) {
        let default_themes: Vec<ThemeConfig> = serde_json::from_str::<ThemeSet>(DEFAULT_THEME)
            .expect("failed to parse default theme.")
            .themes;
        for theme in default_themes.into_iter() {
            if theme.mode.is_dark() {
                self.default_themes.insert(ThemeMode::Dark, Rc::new(theme));
            } else {
                self.default_themes.insert(ThemeMode::Light, Rc::new(theme));
            }
        }
        self.themes = self
            .default_themes
            .values()
            .map(|theme| {
                let name = theme.name.clone();
                (name, Rc::clone(theme))
            })
            .collect();
    }

    async fn load_and_apply(themes_dir: PathBuf, cx: &mut gpui::AsyncApp) {
        let snapshot = smol::unblock(move || load_theme_snapshot(&themes_dir)).await;
        match snapshot {
            Ok(snapshot) => {
                _ = cx.update(move |cx| {
                    // global_mut itself notifies observers, so compare first.
                    if Self::global(cx).needs_snapshot(&snapshot) {
                        Self::global_mut(cx).apply_snapshot(snapshot);
                    }
                });
            }
            Err(error) => tracing::error!(%error, "Failed to load themes"),
        }
    }

    fn needs_snapshot(&self, snapshot: &ThemeSnapshot) -> bool {
        self.loaded_snapshot.as_ref() != Some(&snapshot.identity)
    }

    fn apply_snapshot(&mut self, snapshot: ThemeSnapshot) {
        self.default_themes.clear();
        self.init_default_themes();
        self.has_custom_themes = false;
        for theme in snapshot.themes {
            if self.themes.contains_key(&theme.name) {
                continue;
            }
            let theme = Rc::new(theme);
            if theme.is_default {
                self.default_themes.insert(theme.mode, theme.clone());
            }
            self.has_custom_themes = true;
            self.themes.insert(theme.name.clone(), theme);
        }
        self.loaded_snapshot = Some(snapshot.identity);
    }
}

#[path = "registry_loader.rs"]
mod registry_loader;
use registry_loader::*;

fn is_supported_theme_file(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|ext| ext.to_str()),
        Some("json" | "jsonc")
    )
}

fn parse_theme_set(path: &Path, content: &str) -> std::result::Result<ThemeSet, json5::Error> {
    match path.extension().and_then(|ext| ext.to_str()) {
        Some("jsonc") => json5::from_str::<ThemeSet>(content),
        Some("json") => match serde_json::from_str::<ThemeSet>(content) {
            Ok(theme_set) => Ok(theme_set),
            Err(_) => json5::from_str::<ThemeSet>(content),
        },
        _ => json5::from_str::<ThemeSet>(content),
    }
}

#[cfg(test)]
mod tests {
    use super::{is_supported_theme_file, parse_theme_set};
    use std::path::Path;

    #[test]
    fn parse_theme_set_supports_json_with_comments() {
        let content = r##"
        {
          "name": "Commented Theme",
          "themes": [
            {
              "name": "Commented Theme",
              "mode": "dark",
              "colors": {
                // 允许注释
                "background": "#101010"
              }
            }
          ]
        }
        "##;

        let theme_set = parse_theme_set(Path::new("commented.json"), content)
            .expect("应支持带注释的 json 主题");

        assert_eq!(theme_set.themes.len(), 1);
        assert_eq!(theme_set.themes[0].name.as_ref(), "Commented Theme");
    }

    #[test]
    fn parse_theme_set_supports_jsonc_extension() {
        let content = r##"
        {
          "name": "Commented Theme",
          "themes": [
            {
              "name": "Commented Theme",
              "mode": "dark",
              "colors": {
                "background": "#101010",
              }
            }
          ]
        }
        "##;

        let theme_set =
            parse_theme_set(Path::new("commented.jsonc"), content).expect("应支持 jsonc 主题");

        assert_eq!(theme_set.themes.len(), 1);
        assert_eq!(theme_set.themes[0].name.as_ref(), "Commented Theme");
    }

    #[test]
    fn supported_theme_files_include_json_and_jsonc() {
        assert!(is_supported_theme_file(Path::new("a.json")));
        assert!(is_supported_theme_file(Path::new("a.jsonc")));
        assert!(!is_supported_theme_file(Path::new("a.yaml")));
    }
}

#[cfg(test)]
#[path = "registry_reload_tests.rs"]
mod registry_reload_tests;
