//! A hidden WebView2 window that runs the playback SDK on its own thread.

/// Messages from the page arrive as JSON strings.
pub type OnMessage = Box<dyn Fn(String) + Send + 'static>;

#[cfg(windows)]
mod imp {
    use super::OnMessage;
    use tao::event::Event;
    use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
    use tao::platform::windows::{EventLoopBuilderExtWindows, WindowBuilderExtWindows};
    use tao::window::WindowBuilder;
    use wry::{WebContext, WebViewBuilder};

    pub struct Audio(EventLoopProxy<String>);

    impl Audio {
        pub fn start(on_message: OnMessage) -> Audio {
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let on_message = std::sync::Arc::new(on_message);
                let report = on_message.clone();
                // Keep browser data in AppData, not in a folder beside the exe.
                let data = std::env::var_os("LOCALAPPDATA")
                    .map(|dir| std::path::PathBuf::from(dir).join("Rustify"));
                let mut context = WebContext::new(data);
                let events = EventLoopBuilder::<String>::with_user_event().with_any_thread(true).build();
                tx.send(events.create_proxy()).ok();
                let built = WindowBuilder::new()
                    .with_title("Rustify audio")
                    .with_visible(false)
                    .with_skip_taskbar(true)
                    .build(&events)
                    .map_err(|e| e.to_string())
                    .and_then(|window| {
                        WebViewBuilder::new_with_web_context(&mut context)
                            .with_url("http://127.0.0.1:8888/")
                            .with_autoplay(true)
                            .with_ipc_handler(move |req| on_message(req.into_body()))
                            .build(&window)
                            .map(|view| (window, view))
                            .map_err(|e| e.to_string())
                    });
                let Ok((window, view)) = built else {
                    report(r#"{"type":"error","message":"The WebView2 runtime failed to start."}"#.into());
                    return;
                };
                events.run(move |event, _, flow| {
                    let _keep = &window;
                    *flow = ControlFlow::Wait;
                    if let Event::UserEvent(script) = event {
                        let _ = view.evaluate_script(&script);
                    }
                });
            });
            Audio(rx.recv().expect("audio thread died"))
        }

        pub fn run(&self, script: String) {
            let _ = self.0.send_event(script);
        }
    }
}

#[cfg(not(windows))]
mod imp {
    pub struct Audio;
    impl Audio {
        pub fn start(on_message: super::OnMessage) -> Audio {
            on_message(r#"{"type":"error","message":"Playback is only built for Windows."}"#.into());
            Audio
        }
        pub fn run(&self, _script: String) {}
    }
}

pub use imp::Audio;
