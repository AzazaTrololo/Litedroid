//! The window: a page that talks to the API, shown by the WebView2 of Windows.

use std::error::Error;
use std::path::Path;

use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoop};
use tao::platform::run_return::EventLoopExtRunReturn;
use tao::platform::windows::WindowBuilderExtWindows;
use tao::window::{Icon, Theme, WindowBuilder};
use wry::{NewWindowResponse, WebContext, WebViewBuilder};

/// The whole page; the API serves it at `/`.
pub const PAGE: &str = include_str!("../page/index.html");

/// The mark from the corner of the page, 64 by 64 pixels.
const ICON: &[u8] = include_bytes!("../page/icon.rgba");

/// Of the page, so that the window is not white while the page loads.
const BACKGROUND: (u8, u8, u8, u8) = (0x10, 0x13, 0x18, 0xff);

/// Show the page until the window is closed. `address` is where the API
/// listens, `cache` a folder for the files of WebView2. `shown` is called when
/// nothing can go wrong any more.
pub fn open(
    address: &str,
    token: &str,
    cache: &Path,
    shown: impl FnOnce(),
) -> Result<(), Box<dyn Error>> {
    let icon = Icon::from_rgba(ICON.to_vec(), 64, 64)?;
    let mut events = EventLoop::new();
    let window = WindowBuilder::new()
        .with_title("litedroid")
        .with_window_icon(Some(icon.clone()))
        .with_taskbar_icon(Some(icon))
        .with_inner_size(LogicalSize::new(1280.0, 860.0))
        .with_min_inner_size(LogicalSize::new(960.0, 640.0))
        .with_theme(Some(Theme::Dark))
        .with_background_color(BACKGROUND)
        .build(&events)?;

    let home = format!("http://{address}/");
    let only_home = home.clone();
    let mut context = WebContext::new(Some(cache.to_path_buf()));
    let view = WebViewBuilder::new_with_web_context(&mut context)
        // Handed over here, the token is in no address, history or log.
        .with_initialization_script_for_main_only(
            format!("window.LITEDROID_TOKEN = {token:?};"),
            true,
        )
        // The page has the token, so nothing else may ever take its place.
        .with_navigation_handler(move |url| url.starts_with(&only_home))
        .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
        .with_background_color(BACKGROUND)
        .with_url(&home)
        .build(&window)
        .map_err(|error| format!("cannot show the window, is WebView2 installed? {error}"))?;

    shown();
    let mut hidden = false;
    events.run_return(|event, _, next| {
        *next = ControlFlow::Wait;
        match event {
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => {
                *next = ControlFlow::Exit;
            }
            // WebView2 does not see it by itself, and the page would go on
            // showing a phone to nobody.
            Event::WindowEvent { event: WindowEvent::Resized(_), .. }
                if hidden != window.is_minimized() =>
            {
                hidden = !hidden;
                let _ = view.set_visible(!hidden);
            }
            _ => {}
        }
    });
    Ok(())
}
