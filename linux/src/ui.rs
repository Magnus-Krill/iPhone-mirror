//! Mirror window (winit + wgpu).

use crate::config::Config;
use crate::media::{self, Event as MediaEvent};
use crate::render::{Look, Renderer};
use std::sync::Arc;
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::window::{Window, WindowId, WindowLevel};

pub enum UserEvent {
    Media(MediaEvent),
}

pub struct App {
    cfg: Config,
    shared: Arc<media::Shared>,
    window: Option<Arc<Window>>,
    renderer: Option<Renderer>,
    client: Option<String>,
}

impl App {
    pub fn new(cfg: Config, shared: Arc<media::Shared>) -> Self {
        Self {
            cfg,
            shared,
            window: None,
            renderer: None,
            client: None,
        }
    }

    fn update_title(&self) {
        let Some(w) = &self.window else { return };
        let status = match &self.client {
            Some(name) => format!("{name} - iPhone Mirror"),
            None => format!(
                "iPhone Mirror - choose \"{}\" under Screen Mirroring",
                self.cfg.name
            ),
        };
        w.set_title(&status);
    }

    fn look(&self) -> Look {
        Look {
            radius: 0.0,
            border: 0.0,
            border_color: [0.0; 3],
        }
    }
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let attrs = Window::default_attributes()
            .with_title("iPhone Mirror")
            .with_inner_size(LogicalSize::new(400.0, 860.0))
            .with_window_level(if self.cfg.always_on_top {
                WindowLevel::AlwaysOnTop
            } else {
                WindowLevel::Normal
            });
        let window = Arc::new(el.create_window(attrs).expect("creating window"));
        match Renderer::new(window.clone()) {
            Ok(r) => self.renderer = Some(r),
            Err(e) => {
                tracing::error!("{e:#}");
                el.exit();
                return;
            }
        }
        self.window = Some(window);
        self.update_title();
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => el.exit(),
            WindowEvent::Resized(size) => {
                if let Some(r) = &mut self.renderer {
                    r.resize(size.width, size.height);
                }
            }
            WindowEvent::RedrawRequested => {
                let look = self.look();
                if let Some(r) = &mut self.renderer {
                    r.render(&look);
                }
            }
            _ => {}
        }
    }

    fn user_event(&mut self, _: &ActiveEventLoop, event: UserEvent) {
        let UserEvent::Media(ev) = event;
        match ev {
            MediaEvent::Frame => {
                let frame = self.shared.frame.lock().unwrap().take();
                if let (Some(f), Some(r)) = (frame, &mut self.renderer) {
                    if r.video_size() != Some((f.width, f.height)) {
                        tracing::info!("showing {}x{} video", f.width, f.height);
                    }
                    r.upload(&f);
                }
            }
            MediaEvent::Session { name, .. } => {
                self.client = Some(name);
                self.update_title();
            }
            MediaEvent::Paused => {}
            MediaEvent::Stopped => {
                self.client = None;
                if let Some(r) = &mut self.renderer {
                    r.clear_video();
                }
                self.update_title();
            }
        }
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }
}

pub fn event_loop() -> anyhow::Result<EventLoop<UserEvent>> {
    Ok(EventLoop::<UserEvent>::with_user_event().build()?)
}
