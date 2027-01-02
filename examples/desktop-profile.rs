//! Exercise the actual Slint window without opening a user profile or audio device.
//! Run one workload per process so OS resource counters are comparable.
use slint::{ComponentHandle, LogicalPosition, LogicalSize, ModelRc, VecModel};
use std::time::Instant;

slint::include_modules!();

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let renderer = args.next().ok_or("expected software or femtovg-wgpu")?;
    let workload = args
        .next()
        .ok_or("expected play, scroll, switch or resize")?;
    let period = match workload.as_str() {
        "play" => 250,
        "scroll" | "resize" => 16,
        "switch" => 600,
        _ => return Err("unknown workload".into()),
    };
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name(renderer.clone())
        .select()?;
    let ui = AppWindow::new()?;
    let nav = ui.global::<Nav>();
    nav.set_onboarding_step(-1);
    nav.set_library_tab(LibraryTab::Songs);
    nav.invoke_go(Screen::Library);
    let music = ui.global::<Music>();
    let tracks = (0..2000)
        .map(|i| TrackInfo {
            title: format!("Track {i}").into(),
            artist: "Artist".into(),
            duration: "3:45".into(),
            ..Default::default()
        })
        .collect::<Vec<_>>();
    let rows = (0..tracks.len() as i32)
        .map(|track| SongRef {
            album: 0,
            track,
            from_podcasts: false,
        })
        .collect::<Vec<_>>();
    music.set_albums(ModelRc::new(VecModel::from(vec![Album {
        title: "Album".into(),
        tracks: ModelRc::new(VecModel::from(tracks)),
        ..Default::default()
    }])));
    music.set_library_songs(ModelRc::new(VecModel::from(rows)));
    ui.global::<Browse>().set_songs(music.get_library_songs());
    ui.set_track("Track 0".into());
    music.set_playing(true);
    music.set_has_track(true);
    music.set_seekable(true);
    ui.set_window_shown(true);
    ui.show()?;
    ui.window().set_size(LogicalSize::new(1280., 820.));
    let start = Instant::now();
    let timer = slint::Timer::default();
    let weak = ui.as_weak();
    let mut step = 0;
    timer.start(
        slint::TimerMode::Repeated,
        std::time::Duration::from_millis(period),
        move || {
            let ui = weak.unwrap();
            if start.elapsed().as_secs() >= 7 {
                println!(
                    "{renderer} {workload}: {step} updates, scale={}",
                    ui.window().scale_factor()
                );
                slint::quit_event_loop().unwrap();
                return;
            }
            if start.elapsed().as_secs() < 2 {
                return;
            }
            if step == 0 {
                eprintln!("Starting workload");
            }
            step += 1;
            match workload.as_str() {
                "scroll" => {
                    ui.window()
                        .dispatch_event(slint::platform::WindowEvent::PointerScrolled {
                            position: LogicalPosition::new(700., 400.),
                            delta_x: 0.,
                            delta_y: -36.,
                        })
                }
                "switch" => ui.global::<Nav>().set_player_open(step % 2 == 1),
                "resize" => {
                    let offset = ((step % 80) as f32 - 40.).abs() * 4.;
                    ui.window()
                        .set_size(LogicalSize::new(1120. + offset, 740. + offset / 2.));
                }
                _ => ui
                    .global::<Music>()
                    .set_progress(start.elapsed().as_secs_f32() / 225.),
            }
        },
    );
    slint::run_event_loop()?;
    Ok(())
}
