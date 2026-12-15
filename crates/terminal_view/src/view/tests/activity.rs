use super::*;

/// RAII：持全局 HOME 锁 + 设置临时 HOME；Drop 时恢复原 HOME 并清理目录（panic 安全）。
#[cfg(target_os = "macos")]
struct TestHome {
    _guard: std::sync::MutexGuard<'static, ()>,
    previous: Option<std::ffi::OsString>,
    dir: std::path::PathBuf,
}

#[cfg(target_os = "macos")]
impl TestHome {
    fn acquire(tag: &str) -> std::io::Result<Self> {
        let guard = one_core::home_env_test_lock();
        let previous = std::env::var_os("HOME");
        let dir = std::env::temp_dir().join(format!(
            "omnihub-terminal-view-test-home-{tag}-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir)?;
        std::env::set_var("HOME", &dir);
        Ok(Self {
            _guard: guard,
            previous,
            dir,
        })
    }
}

#[cfg(target_os = "macos")]
impl Drop for TestHome {
    fn drop(&mut self) {
        if let Some(home) = &self.previous {
            std::env::set_var("HOME", home);
        } else {
            std::env::remove_var("HOME");
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[cfg(target_os = "macos")]
#[test]
fn local_terminal_view_reports_blocking_activity_after_keyboard_input() -> anyhow::Result<()> {
    let _home = TestHome::acquire("keyboard")?;
    let mut cx = TestAppContext::single();
    cx.update(one_core::gpui_tokio::init);
    cx.update(one_core::storage::init);
    cx.update(gpui_component::init);

    let window = cx.update(|cx| {
        cx.open_window(Default::default(), |window, cx| {
            <gpui::App as gpui::AppContext>::new(cx, |cx| {
                TerminalView::new(LocalConfig::default(), window, cx)
            })
        })
    })?;

    window.update(&mut cx, |view, window, cx| {
        window.focus(&view.focus_handle, cx);
    })?;

    thread::sleep(Duration::from_millis(800));
    cx.simulate_keystrokes(*window, "s l e e p space 5 enter");

    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        cx.run_until_parked();

        let has_blocking = window.update(&mut cx, |view, _window, cx| {
            view.has_blocking_terminal_activity(cx)
        })?;
        if has_blocking {
            break;
        }

        if Instant::now() >= deadline {
            anyhow::bail!("TerminalView 在键盘输入后仍未识别到 blocking activity");
        }

        thread::sleep(Duration::from_millis(50));
    }

    window.update(&mut cx, |view, _window, cx| view.shutdown_for_close(cx))?;
    cx.run_until_parked();
    Ok(())
}

#[cfg(target_os = "macos")]
#[test]
fn local_terminal_view_reports_blocking_activity_after_top_command() -> anyhow::Result<()> {
    let _home = TestHome::acquire("top")?;
    let mut cx = TestAppContext::single();
    cx.update(one_core::gpui_tokio::init);
    cx.update(one_core::storage::init);
    cx.update(gpui_component::init);

    let window = cx.update(|cx| {
        cx.open_window(Default::default(), |window, cx| {
            <gpui::App as gpui::AppContext>::new(cx, |cx| {
                TerminalView::new(LocalConfig::default(), window, cx)
            })
        })
    })?;

    window.update(&mut cx, |view, window, cx| {
        window.focus(&view.focus_handle, cx);
    })?;

    thread::sleep(Duration::from_millis(800));
    cx.simulate_keystrokes(*window, "t o p enter");

    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        cx.run_until_parked();

        let has_blocking = window.update(&mut cx, |view, _window, cx| {
            view.has_blocking_terminal_activity(cx)
        })?;
        if has_blocking {
            break;
        }

        if Instant::now() >= deadline {
            let visible = window.update(&mut cx, |view, _window, cx| {
                view.terminal.read(cx).visible_content()
            })?;
            anyhow::bail!(
                "TerminalView 在执行 top 后仍未识别到 blocking activity，visible_content={visible:?}"
            );
        }

        thread::sleep(Duration::from_millis(50));
    }

    window.update(&mut cx, |view, _window, cx| view.shutdown_for_close(cx))?;
    cx.run_until_parked();
    Ok(())
}
