use super::*;

pub(super) struct ThemeSnapshot {
    pub themes: Vec<ThemeConfig>,
    // Exact canonical serialized config avoids collisions and ignores comments.
    pub identity: Vec<u8>,
}

pub(super) fn load_theme_snapshot(directory: &Path) -> Result<ThemeSnapshot> {
    let mut themes = Vec::new();
    if directory.exists() {
        let mut paths = fs::read_dir(directory)?
            .map(|entry| entry.map(|entry| entry.path()))
            .collect::<std::io::Result<Vec<_>>>()?;
        paths.sort();
        for path in paths {
            if !path.is_file() || !is_supported_theme_file(&path) {
                continue;
            }
            let content = fs::read_to_string(&path)?;
            match parse_theme_set(&path, &content) {
                Ok(set) => themes.extend(set.themes),
                Err(error) => {
                    tracing::warn!(path = %path.display(), %error, "Ignored invalid theme file")
                }
            }
        }
    }
    let identity = serde_json::to_vec(&themes)?;
    Ok(ThemeSnapshot { themes, identity })
}

pub(super) fn is_theme_event(event: &notify::Event) -> bool {
    matches!(
        event.kind,
        notify::EventKind::Create(_) | notify::EventKind::Modify(_) | notify::EventKind::Remove(_)
    ) && event.paths.iter().any(|path| is_supported_theme_file(path))
}

pub(super) fn create_theme_watcher(
    directory: &Path,
    tx: smol::channel::Sender<()>,
) -> Result<notify::RecommendedWatcher> {
    fs::create_dir_all(directory)?;
    let mut watcher = notify::recommended_watcher(move |result: notify::Result<notify::Event>| {
        match result {
            Ok(event) if is_theme_event(&event) => {
                // One pending notification is enough: reload always reads the latest state.
                let _ = tx.try_send(());
            }
            Err(error) => tracing::warn!(%error, "Theme watcher event failed"),
            _ => {}
        }
    })?;
    watcher.watch(directory, notify::RecursiveMode::NonRecursive)?;
    Ok(watcher)
}

pub(super) async fn next_theme_change(rx: &smol::channel::Receiver<()>, delay: Duration) -> bool {
    if rx.recv().await.is_err() {
        return false;
    }
    loop {
        smol::Timer::after(delay).await;
        let mut received_more = false;
        while rx.try_recv().is_ok() {
            received_more = true;
        }
        if !received_more || delay.is_zero() {
            return true;
        }
    }
}
