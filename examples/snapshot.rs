// TEMPORARY: renders screens offscreen for a visual check. Delete before committing.
use std::{fs, io::Write, rc::Rc};

use slint::{Rgb8Pixel, platform::{
    software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
    PointerEventButton, WindowEvent,
}};

slint::include_modules!();

const W: u32 = 1280;
const H: u32 = 820;

struct Platform(Rc<MinimalSoftwareWindow>);

impl slint::platform::Platform for Platform {
    fn create_window_adapter(
        &self,
    ) -> Result<Rc<dyn slint::platform::WindowAdapter>, slint::PlatformError> {
        Ok(self.0.clone())
    }
}

fn shoot(window: &MinimalSoftwareWindow, dir: &str, name: &str) {
    slint::platform::update_timers_and_animations();
    let mut buffer = vec![Rgb8Pixel::default(); (W * H) as usize];
    window.request_redraw();
    window.draw_if_needed(|renderer| {
        renderer.render(&mut buffer, W as usize);
    });
    let mut file = fs::File::create(format!("{dir}/{name}.ppm")).unwrap();
    write!(file, "P6 {W} {H} 255\n").unwrap();
    for p in &buffer {
        file.write_all(&[p.r, p.g, p.b]).unwrap();
    }
}

fn click(window: &MinimalSoftwareWindow, x: f32, y: f32) {
    let position = slint::LogicalPosition::new(x, y);
    window.dispatch_event(WindowEvent::PointerMoved { position });
    window.dispatch_event(WindowEvent::PointerPressed { position, button: PointerEventButton::Left });
    window.dispatch_event(WindowEvent::PointerReleased { position, button: PointerEventButton::Left });
    window.dispatch_event(WindowEvent::PointerExited);
}

fn main() {
    let dir = std::env::args().nth(1).expect("output dir");
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Platform(window.clone()))).unwrap();
    let ui = AppWindow::new().unwrap();
    ui.set_volume(0.7);
    window.set_size(slint::PhysicalSize::new(W, H));
    ui.show().unwrap();

    shoot(&window, &dir, "1-listen");
    click(&window, 400.0, 250.0);
    shoot(&window, &dir, "2-album");
    click(&window, 300.0, 512.0);
    shoot(&window, &dir, "3-artist");
    click(&window, 50.0, 172.0);
    shoot(&window, &dir, "4-search");
    click(&window, 50.0, 216.0);
    shoot(&window, &dir, "5-library");
    click(&window, 100.0, 313.0);
    shoot(&window, &dir, "6-playlist");
    click(&window, 90.0, 779.0);
    shoot(&window, &dir, "7-now-playing");
    click(&window, 1135.0, 50.0);
    shoot(&window, &dir, "8-lyrics");
}
