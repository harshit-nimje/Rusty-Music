//! Audio runs in a child process (`rusty-music --audio`) that hosts the playback SDK in a hidden
//! WebView2 window. Scripts go in on stdin, page messages come out on stdout, one per line.
//! A crash there is reported in the UI instead of taking the whole app down.

/// Messages from the page arrive as JSON strings.
pub type OnMessage = Box<dyn Fn(String) + Send + 'static>;

#[cfg(windows)]
mod imp {
    use super::OnMessage;
    use std::io::{BufRead, BufReader, Write};
    use std::process::{ChildStdin, Command, Stdio};
    use std::sync::Mutex;
    use tao::event::Event;
    use tao::event_loop::{ControlFlow, EventLoopBuilder};
    use tao::window::WindowBuilder;
    use wry::{MemoryUsageLevel, WebContext, WebViewBuilder, WebViewBuilderExtWindows, WebViewExtWindows};

    fn error(message: String) -> String {
        serde_json::json!({ "type": "error", "message": message }).to_string()
    }

    pub struct Audio(Option<Mutex<ChildStdin>>);

    impl Audio {
        pub fn start(on_message: OnMessage) -> Audio {
            let spawned = std::env::current_exe().and_then(|exe| {
                Command::new(exe).arg("--audio").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()
            });
            let mut child = match spawned {
                Ok(child) => child,
                Err(e) => {
                    on_message(error(format!("Could not start the audio engine: {e}")));
                    return Audio(None);
                }
            };
            let stdin = child.stdin.take().map(Mutex::new);
            let stdout = child.stdout.take();
            std::thread::spawn(move || {
                if let Some(out) = stdout {
                    for line in BufReader::new(out).lines().map_while(Result::ok) {
                        on_message(line);
                    }
                }
                let code = child.wait().ok().and_then(|s| s.code()).unwrap_or(-1);
                on_message(error(format!("The audio engine stopped (code 0x{code:08X}).")));
            });
            Audio(stdin)
        }

        pub fn run(&self, script: String) {
            if let Some(stdin) = &self.0 {
                let _ = writeln!(stdin.lock().unwrap(), "{script}");
            }
        }
    }

    fn emit(line: &str) {
        let mut out = std::io::stdout();
        let _ = writeln!(out, "{line}");
        let _ = out.flush();
    }

    /// Entry point of the child process.
    pub fn child() -> Result<(), Box<dyn std::error::Error>> {
        let events = EventLoopBuilder::<Option<String>>::with_user_event().build();
        let proxy = events.create_proxy();
        std::thread::spawn(move || {
            for line in std::io::stdin().lock().lines().map_while(Result::ok) {
                let _ = proxy.send_event(Some(line));
            }
            // The app closed the pipe, so there is nothing left to play for.
            let _ = proxy.send_event(None);
        });
        let window = WindowBuilder::new().with_title("Rusty Music audio").with_visible(false).build(&events)?;
        // Keep browser data in AppData, not in a folder beside the exe.
        let data = Some(crate::store::data_dir());
        let mut context = WebContext::new(data);
        // These replace wry's default arguments, so its two defaults are repeated first.
        let view = WebViewBuilder::new_with_web_context(&mut context)
            .with_additional_browser_args(
                "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection \
                 --autoplay-policy=no-user-gesture-required --disable-gpu --renderer-process-limit=1 \
                 --disable-extensions --disable-background-networking --js-flags=--max-old-space-size=64",
            )
            .with_url("http://127.0.0.1:8888/")
            .with_autoplay(true)
            .with_ipc_handler(|req| emit(req.body()))
            .build(&window)
            .inspect_err(|e| emit(&error(format!("WebView2 failed to start: {e}"))))?;
        // Ask WebView2 to give memory back; the page only relays the player.
        let _ = view.set_memory_usage_level(MemoryUsageLevel::Low);
        events.run(move |event, _, flow| {
            let _keep = &window;
            *flow = ControlFlow::Wait;
            match event {
                Event::UserEvent(Some(script)) => {
                    let _ = view.evaluate_script(&script);
                }
                Event::UserEvent(None) => *flow = ControlFlow::Exit,
                _ => {}
            }
        })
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
    pub fn child() -> Result<(), Box<dyn std::error::Error>> {
        Err("Playback is only built for Windows.".into())
    }
}

pub use imp::{child, Audio};
