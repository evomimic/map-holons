//! One application-lifetime shell, independent of backend and page lifetimes.
use tauri::{AppHandle, Manager, Runtime, Webview, WebviewBuilder, WebviewUrl, Window};
use welcome::commands::{NATIVE_WINDOW_LABEL, PAGE, WINDOW_LABEL};

#[derive(Clone, Copy)]
pub(crate) enum Surface {
    Welcome,
    Navigator,
}

/// All creation/lookup/transition decisions run on the native UI thread. Tauri's
/// window registry is authoritative; no cached handle can outlive its window.
pub(crate) struct NativeWindowService;

impl NativeWindowService {
    pub(crate) fn show<R: Runtime>(
        app: &AppHandle<R>,
        surface: Surface,
    ) -> Result<Webview<R>, String> {
        let (send, receive) = std::sync::mpsc::sync_channel(1);
        let handle = app.clone();
        app.run_on_main_thread(move || {
            let _ = send.send(Self::show_on_main(&handle, surface));
        })
        .map_err(|e| e.to_string())?;
        receive.recv().map_err(|e| e.to_string())?
    }

    fn show_on_main<R: Runtime>(
        app: &AppHandle<R>,
        surface: Surface,
    ) -> Result<Webview<R>, String> {
        let (label, page, title, previous) = match surface {
            Surface::Welcome => (WINDOW_LABEL, PAGE, "Welcome to MAP", "navigator"),
            Surface::Navigator => {
                ("navigator", "index.html", "MAP — Space Navigator", WINDOW_LABEL)
            }
        };
        if let Some(view) = app.get_webview(label) {
            if view.window().label() != NATIVE_WINDOW_LABEL {
                return Err("The requested surface belongs to another native window".into());
            }
            return Ok(view);
        }
        let (shell, created) = match app.get_window(NATIVE_WINDOW_LABEL) {
            Some(window) => (window, false),
            None => (
                tauri::window::WindowBuilder::new(app, NATIVE_WINDOW_LABEL)
                    .title("Welcome to MAP")
                    .inner_size(1280.0, 1040.0)
                    .min_inner_size(640.0, 700.0)
                    .visible(false)
                    .build()
                    .map_err(|e| e.to_string())?,
                true,
            ),
        };
        let result = Self::mount(&shell, surface, label, page, title, created);
        match result {
            Ok(view) => {
                if let Some(old) = app.get_webview(previous) {
                    if old.window().label() != shell.label() {
                        let _ = view.close();
                        return Err("The previous surface belongs to another native window".into());
                    }
                    if let Err(error) = old.close() {
                        let _ = view.close();
                        let _ = old.set_focus();
                        return Err(error.to_string());
                    }
                }
                Ok(view)
            }
            Err(error) => {
                if let Some(view) = app.get_webview(label) {
                    let _ = view.close();
                }
                // A shell which has never been presented is not a capture target.
                if created {
                    let _ = shell.close();
                }
                Err(error)
            }
        }
    }

    fn mount<R: Runtime>(
        shell: &Window<R>,
        surface: Surface,
        label: &str,
        page: &str,
        title: &str,
        created: bool,
    ) -> Result<Webview<R>, String> {
        let size = shell
            .inner_size()
            .map_err(|e| e.to_string())?
            .to_logical::<f64>(shell.scale_factor().map_err(|e| e.to_string())?);
        let view = shell
            .add_child(
                WebviewBuilder::new(label, WebviewUrl::App(page.into()))
                    .auto_resize()
                    .on_navigation(move |url| match surface {
                        Surface::Welcome => welcome::commands::approved_page(WINDOW_LABEL, url),
                        Surface::Navigator => {
                            crate::packaged_navigator::approved_page("navigator", url)
                        }
                    }),
                tauri::LogicalPosition::new(0.0, 0.0),
                size,
            )
            .map_err(|e| e.to_string())?;
        if created {
            welcome::window_placement::show_fitted(shell, (640.0, 700.0), None)
                .map_err(|e| e.to_string())?;
        }
        shell.set_title(title).map_err(|e| e.to_string())?;
        view.set_focus().map_err(|e| e.to_string())?;
        Ok(view)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn concurrent_lazy_requests_are_serialized_by_the_ui_thread() {
        let app = tauri::test::mock_builder()
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        let success = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let observed = success.clone();
        app.run(move |handle, event| {
            if !matches!(event, tauri::RunEvent::Ready) {
                return;
            }
            let app = handle.clone();
            let success = observed.clone();
            std::thread::spawn(move || {
                let requests: Vec<_> = (0..6)
                    .map(|_| {
                        let app = app.clone();
                        std::thread::spawn(move || {
                            NativeWindowService::show(&app, Surface::Welcome)
                                .map(|view| view.window().label().to_owned())
                        })
                    })
                    .collect();
                let correct = requests.into_iter().all(
                    |task| matches!(task.join(), Ok(Ok(label)) if label == NATIVE_WINDOW_LABEL),
                );
                let inspect = app.clone();
                app.run_on_main_thread(move || {
                    success.store(
                        correct && inspect.windows().len() == 1 && inspect.webviews().len() == 1,
                        std::sync::atomic::Ordering::SeqCst,
                    );
                    inspect.get_window(NATIVE_WINDOW_LABEL).unwrap().close().unwrap();
                })
                .unwrap();
            });
        });
        assert!(success.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[test]
    fn repeated_requests_and_reset_content_reuse_one_shell() {
        let app = tauri::test::mock_builder()
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        let welcome = NativeWindowService::show(app.handle(), Surface::Welcome).unwrap();
        let first_window = welcome.window().label().to_owned();
        for _ in 0..3 {
            NativeWindowService::show(app.handle(), Surface::Welcome).unwrap();
        }
        let navigator = NativeWindowService::show(app.handle(), Surface::Navigator).unwrap();
        assert_eq!(navigator.window().label(), first_window);
        assert!(app.get_webview(WINDOW_LABEL).is_none());
        let welcome = NativeWindowService::show(app.handle(), Surface::Welcome).unwrap();
        assert_eq!(welcome.window().label(), first_window);
        NativeWindowService::show(app.handle(), Surface::Navigator).unwrap();
        assert_eq!(app.windows().len(), 1);
        assert_eq!(app.webviews().len(), 1);
    }
}
