mod app;
mod data;
mod single_instance;

use std::time::Duration;

use app::AppView;
use ely_gpui_component::{
    Assets,
    theme::{Mode, Theme},
};
use gpui::{
    App, AppContext, Bounds, TitlebarOptions, WindowBounds, WindowOptions, px, size,
};

fn main() {
    let Some((show_rx, _instance_guard)) = single_instance::acquire() else {
        return;
    };
    let (width, height) = std::env::var("APT_GUI_GPUI_WINDOW")
        .ok()
        .and_then(|value| {
            let (w, h) = value.split_once('x')?;
            Some((w.parse::<f32>().ok()?, h.parse::<f32>().ok()?))
        })
        .unwrap_or((1024.0, 720.0));
    let mode = match std::env::var("APT_GUI_GPUI_THEME").as_deref() {
        Ok("light") => Mode::Light,
        Ok("dark") => Mode::Dark,
        _ => match data::saved_theme().as_deref() {
            Some("light") => Mode::Light,
            _ => Mode::Dark,
        },
    };

    gpui_platform::application()
        .with_assets(Assets)
        .run(move |cx: &mut App| {
            ely_gpui_component::init(cx).expect("Ely failed to start");
            Theme::set_mode_now(mode, cx);
            let bounds = Bounds::centered(None, size(px(width), px(height)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(640.0), px(560.0))),
                titlebar: Some(TitlebarOptions {
                    title: Some("APT 图形化包管理器（GPUI）".into()),
                    ..Default::default()
                }),
                ..Default::default()
            };
            let opening = cx.open_window(options, |window, cx| {
                cx.new(|cx| AppView::new(window, cx))
            });
            cx.spawn(async move |cx| {
                if let Ok(window) = opening.await {
                    loop {
                        if show_rx.try_recv().is_ok() {
                            let _ = window.update(cx, |_, window, cx| {
                                window.activate_window();
                                cx.activate(true);
                            });
                        }
                        cx.background_executor()
                            .timer(Duration::from_millis(200))
                            .await;
                    }
                }
            })
            .detach();
            cx.activate(true);
        });
}
