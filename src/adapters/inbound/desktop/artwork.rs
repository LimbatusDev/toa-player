use std::{
    cell::{OnceCell, RefCell},
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::{Arc, Weak, mpsc},
};

use slint::{
    ComponentHandle, Image, Model, ModelNotify, ModelRc, ModelTracker, Rgba8Pixel,
    SharedPixelBuffer,
};
use toa_core::domain::Cover;

use super::{AppWindow, Music, PodcastState};
use crate::adapters::outbound::podcasts::download;

#[derive(Clone, Copy)]
pub(super) enum Artwork {
    Albums,
    Scan,
    Playing,
    Podcasts,
    Episodes,
    PodcastSearch,
}

impl Artwork {
    pub(super) fn select_playing(ui: &AppWindow, cover: Option<&Cover>) {
        let music = ui.global::<Music>();
        let Some(cover) = cover else {
            music.set_current_artwork(ModelRc::default());
            music.set_cover(Image::default());
            return;
        };
        let current = music.get_current_artwork();
        if let Some(model) = current.as_any().downcast_ref::<Covers>()
            && matches!(model.covers.borrow().first(), Some(Some(Source::Local(old))) if old == cover)
        {
            return;
        }
        // Replacing the model invalidates its request. Keep the displayed
        // image until the new request completes, including on rapid skips.
        let model = Self::Playing.model(ui, vec![Some(cover.clone())]);
        music.set_current_artwork(model.clone());
        model.row_data(0);
    }

    pub fn model(self, ui: &AppWindow, covers: Vec<Option<Cover>>) -> ModelRc<Image> {
        self.sources(
            ui,
            covers
                .into_iter()
                .map(|cover| cover.map(Source::Local))
                .collect(),
        )
    }

    pub fn remote_model(
        self,
        ui: &AppWindow,
        urls: Vec<String>,
        cache: Option<&Path>,
    ) -> ModelRc<Image> {
        let cache = cache.map(|dir| Arc::new(dir.to_owned()));
        let covers = urls
            .into_iter()
            .map(|url| {
                (!url.is_empty()).then(|| Source::Remote {
                    url,
                    cache: cache.clone(),
                })
            })
            .collect();
        self.sources(ui, covers)
    }

    fn sources(self, ui: &AppWindow, covers: Vec<Option<Source>>) -> ModelRc<Image> {
        ModelRc::new(Covers {
            ui: ui.as_weak(),
            target: self,
            covers: RefCell::new(covers),
            cache: RefCell::default(),
            notify: ModelNotify::default(),
            worker: OnceCell::new(),
        })
    }

    pub(super) fn update_albums(
        ui: &AppWindow,
        keep: usize,
        covers_from: impl FnOnce(usize) -> Vec<Option<Cover>>,
    ) {
        let music = ui.global::<Music>();
        let model = music.get_artwork();
        if keep > 0
            && let Some(current) = model.as_any().downcast_ref::<Covers>()
        {
            let mut covers = current.covers.borrow_mut();
            covers.truncate(keep);
            covers.extend(
                covers_from(keep)
                    .into_iter()
                    .map(|cover| cover.map(Source::Local)),
            );
            drop(covers);
            current.cache.borrow_mut().retain(|entry| entry.row < keep);
            current.notify.reset();
        } else {
            music.set_artwork(Self::Albums.model(ui, covers_from(0)));
        }
    }
}

#[derive(Clone)]
enum Source {
    Local(Cover),
    Remote {
        url: String,
        cache: Option<Arc<PathBuf>>,
    },
}

impl Source {
    fn pixels(&self, target: Artwork) -> Option<SharedPixelBuffer<Rgba8Pixel>> {
        match self {
            Self::Local(cover) => decode(cover, !matches!(target, Artwork::Playing)),
            Self::Remote {
                url,
                cache: Some(dir),
            } => cached_pixels(url, dir, 120),
            Self::Remote { url, cache: None } => {
                let bytes = download::fetch_preview_bytes(url)?;
                Some(pixels(image::load_from_memory(&bytes).ok()?, 120))
            }
        }
    }
}

struct Entry {
    row: usize,
    request: Arc<()>,
    image: Image,
}

struct Covers {
    ui: slint::Weak<AppWindow>,
    target: Artwork,
    covers: RefCell<Vec<Option<Source>>>,
    cache: RefCell<VecDeque<Entry>>,
    notify: ModelNotify,
    worker: OnceCell<mpsc::Sender<(Weak<()>, Source)>>,
}

impl Model for Covers {
    type Data = Image;

    fn row_count(&self) -> usize {
        self.covers.borrow().len()
    }

    fn row_data(&self, row: usize) -> Option<Image> {
        let covers = self.covers.borrow();
        let Some(cover) = covers.get(row)? else {
            return Some(Image::default());
        };
        let mut cache = self.cache.borrow_mut();
        if let Some(index) = cache.iter().position(|item| item.row == row) {
            let entry = cache.remove(index).unwrap();
            let image = entry.image.clone();
            cache.push_front(entry);
            return Some(image);
        }
        // Bound both decoded images and outstanding requests. Scrolling or
        // replacing the model drops the only strong reference to evicted work.
        let request = Arc::new(());
        let worker = self
            .worker
            .get_or_init(|| start(self.ui.clone(), self.target));
        let _ = worker.send((Arc::downgrade(&request), cover.clone()));
        cache.push_front(Entry {
            row,
            request,
            image: Image::default(),
        });
        cache.truncate(96);
        Some(Image::default())
    }

    fn model_tracker(&self) -> &dyn ModelTracker {
        &self.notify
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

fn start(ui: slint::Weak<AppWindow>, target: Artwork) -> mpsc::Sender<(Weak<()>, Source)> {
    let (tx, rx) = mpsc::channel::<(Weak<()>, Source)>();
    std::thread::spawn(move || {
        for (request, cover) in rx {
            if request.strong_count() == 0 {
                continue;
            }
            let pixels = cover.pixels(target);
            if pixels.is_none() && !matches!(target, Artwork::Playing) {
                continue;
            }
            let _ = ui.upgrade_in_event_loop(move |ui| {
                let Some(request) = request.upgrade() else {
                    return;
                };
                let music = ui.global::<Music>();
                let model = match target {
                    Artwork::Albums => music.get_artwork(),
                    Artwork::Scan => ui.global::<super::Sources>().get_scan_covers(),
                    Artwork::Playing => music.get_current_artwork(),
                    Artwork::Podcasts => ui.global::<PodcastState>().get_podcast_covers(),
                    Artwork::Episodes => ui.global::<PodcastState>().get_episode_covers(),
                    Artwork::PodcastSearch => ui.global::<PodcastState>().get_search_covers(),
                };
                let Some(model) = model.as_any().downcast_ref::<Covers>() else {
                    return;
                };
                let mut cache = model.cache.borrow_mut();
                if let Some(entry) = cache.iter_mut().find(|e| Arc::ptr_eq(&request, &e.request)) {
                    entry.image = pixels.map(Image::from_rgba8).unwrap_or_default();
                    if matches!(target, Artwork::Playing) {
                        // Failed reads must retire the previous cover too.
                        music.set_cover(entry.image.clone());
                    }
                    let row = entry.row;
                    drop(cache);
                    model.notify.row_changed(row);
                }
            });
        }
    });
    tx
}

fn open_image(path: &Path) -> Option<image::DynamicImage> {
    image::ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?
        .decode()
        .ok()
}

pub(super) fn cached_pixels(
    url: &str,
    dir: &Path,
    limit: u32,
) -> Option<SharedPixelBuffer<Rgba8Pixel>> {
    let cover = download::cached_cover(url, dir)?;
    let image = cover.decoded.or_else(|| open_image(&cover.path))?;
    Some(pixels(image, limit))
}

fn decode(cover: &Cover, thumbnail: bool) -> Option<SharedPixelBuffer<Rgba8Pixel>> {
    let image = cover
        .thumbnail
        .as_ref()
        .filter(|_| thumbnail)
        .and_then(|p| open_image(p))
        .or_else(|| open_image(&cover.path))?;
    Some(pixels(image, if thumbnail { 220 } else { 800 }))
}

fn pixels(mut image: image::DynamicImage, limit: u32) -> SharedPixelBuffer<Rgba8Pixel> {
    if image.width().max(image.height()) > limit {
        image = image.thumbnail(limit, limit);
    }
    let data = image.into_rgba8();
    SharedPixelBuffer::clone_from_slice(data.as_raw(), data.width(), data.height())
}

#[test]
fn playing_cover_blends_ready_images_and_clears_missing_art() {
    use i_slint_backend_testing::mock_elapsed_time;
    use std::time::Duration;

    let ui = super::tests::test_window();
    ui.global::<super::Nav>().set_onboarding_step(-1);
    let music = ui.global::<Music>();
    music.set_compact(true);
    let image = |rgb: [u8; 3]| Image::from_rgb8(SharedPixelBuffer::clone_from_slice(&rgb, 1, 1));
    music.set_cover(image([255, 0, 0]));
    ui.show().unwrap();
    let pixel = |ms| {
        mock_elapsed_time(Duration::from_millis(ms));
        slint::platform::update_timers_and_animations();
        let frame = ui.window().take_snapshot().unwrap();
        frame.as_slice()[88 * frame.width() as usize + 36]
    };
    pixel(0);
    assert_eq!(pixel(500).r, 255);
    music.set_cover(image([0, 255, 0]));
    assert_eq!(pixel(0).r, 255);
    let mid = pixel(80);
    assert!(mid.r > 0 && mid.g > 0);
    music.set_cover(image([0, 0, 255]));
    pixel(0);
    assert_eq!(pixel(250).b, 255);
    Artwork::select_playing(&ui, None);
    assert_eq!(music.get_cover().size().width, 0);
    let placeholder = pixel(0);
    assert!(placeholder.r > 0 || placeholder.g > 0);
}

#[test]
fn missing_thumbnail_uses_a_bounded_copy_of_the_full_cover() {
    let dir = tempfile::tempdir().unwrap();
    let cover = Cover {
        path: dir.path().join("cover.png"),
        thumbnail: Some(dir.path().join("missing.png")),
    };
    image::RgbaImage::new(440, 220).save(&cover.path).unwrap();
    let thumb = decode(&cover, true).unwrap();
    assert_eq!((thumb.width(), thumb.height()), (220, 110));
    assert_eq!(decode(&cover, false).unwrap().width(), 440);
}

#[test]
#[ignore = "manual cover load timings; set TOA_PROFILE_DB to a music.sqlite3 file"]
fn cover_load_timings() {
    use std::time::{Duration, Instant};

    let Some(file) = std::env::var_os("TOA_PROFILE_DB") else {
        eprintln!("Set TOA_PROFILE_DB to profile a library.");
        return;
    };
    let covers = crate::Database::sample_covers(Path::new(&file)).unwrap();
    assert!(!covers.is_empty(), "no covers to measure");
    i_slint_backend_testing::init_integration_test_with_system_time();
    let ui = AppWindow::new().unwrap();
    let music = ui.global::<Music>();
    // Replay a new grid row or a track change. Include worker startup, queueing
    // and delivery to Slint; check readiness every millisecond, before painting.
    for (label, target, batch) in [
        ("scroll", Artwork::Albums, 4),
        ("track change", Artwork::Playing, 1),
    ] {
        let mut times = Vec::new();
        for _ in 0..5 {
            for chunk in covers.chunks(batch) {
                let model = target.model(&ui, chunk.iter().cloned().map(Some).collect());
                if matches!(target, Artwork::Playing) {
                    music.set_current_artwork(model.clone());
                } else {
                    music.set_artwork(model.clone());
                }
                let start = Instant::now();
                for image in model.iter() {
                    assert_eq!(image.size().width, 0);
                }
                let timer = slint::Timer::default();
                timer.start(
                    slint::TimerMode::Repeated,
                    Duration::from_millis(1),
                    move || {
                        assert!(
                            start.elapsed() < Duration::from_secs(5),
                            "unreadable cover or timeout"
                        );
                        if model.iter().all(|image| image.size().width > 0) {
                            slint::quit_event_loop().unwrap();
                        }
                    },
                );
                slint::run_event_loop_until_quit().unwrap();
                times.push(start.elapsed());
            }
        }
        times.sort_unstable();
        let n = times.len();
        eprintln!(
            "{label}: {n} batches, p50 {:?}, p95 {:?}",
            times[n / 2],
            times[n * 95 / 100]
        );
    }
}
