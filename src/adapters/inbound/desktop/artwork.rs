use std::{
    cell::{OnceCell, RefCell},
    collections::VecDeque,
    sync::{Arc, Weak, mpsc},
};

use slint::{
    ComponentHandle, Image, Model, ModelNotify, ModelRc, ModelTracker, Rgba8Pixel,
    SharedPixelBuffer,
};
use toa_core::domain::Cover;

use super::{AppWindow, Music};

#[derive(Clone, Copy)]
pub(super) enum Artwork {
    Albums,
    Scan,
    Playing,
    Podcasts,
}

impl Artwork {
    pub fn model(self, ui: &AppWindow, covers: Vec<Option<Cover>>) -> ModelRc<Image> {
        ModelRc::new(Covers {
            ui: ui.as_weak(),
            target: self,
            covers,
            cache: RefCell::default(),
            notify: ModelNotify::default(),
            worker: OnceCell::new(),
        })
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
    covers: Vec<Option<Cover>>,
    cache: RefCell<VecDeque<Entry>>,
    notify: ModelNotify,
    worker: OnceCell<mpsc::Sender<(Weak<()>, Cover)>>,
}

impl Model for Covers {
    type Data = Image;

    fn row_count(&self) -> usize {
        self.covers.len()
    }

    fn row_data(&self, row: usize) -> Option<Image> {
        let Some(cover) = self.covers.get(row)? else {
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

fn start(ui: slint::Weak<AppWindow>, target: Artwork) -> mpsc::Sender<(Weak<()>, Cover)> {
    let (tx, rx) = mpsc::channel::<(Weak<()>, Cover)>();
    std::thread::spawn(move || {
        for (request, cover) in rx {
            if request.strong_count() == 0 {
                continue;
            }
            let Some(pixels) = decode(&cover, !matches!(target, Artwork::Playing)) else {
                continue;
            };
            let _ = ui.upgrade_in_event_loop(move |ui| {
                let Some(request) = request.upgrade() else {
                    return;
                };
                let music = ui.global::<Music>();
                let model = match target {
                    Artwork::Albums => music.get_artwork(),
                    Artwork::Scan => ui.global::<super::Sources>().get_scan_covers(),
                    Artwork::Playing => music.get_current_artwork(),
                    Artwork::Podcasts => ui.global::<super::PodcastState>().get_podcast_covers(),
                };
                let Some(model) = model.as_any().downcast_ref::<Covers>() else {
                    return;
                };
                let mut cache = model.cache.borrow_mut();
                if let Some(entry) = cache.iter_mut().find(|e| Arc::ptr_eq(&request, &e.request)) {
                    entry.image = Image::from_rgba8(pixels);
                    let row = entry.row;
                    drop(cache);
                    model.notify.row_changed(row);
                }
            });
        }
    });
    tx
}

fn open_image(path: &std::path::Path) -> Option<image::DynamicImage> {
    image::ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?
        .decode()
        .ok()
}

fn decode(cover: &Cover, thumbnail: bool) -> Option<SharedPixelBuffer<Rgba8Pixel>> {
    let mut image = cover
        .thumbnail
        .as_ref()
        .filter(|_| thumbnail)
        .and_then(|p| open_image(p))
        .or_else(|| open_image(&cover.path))?;
    let limit = if thumbnail { 220 } else { 800 };
    if image.width().max(image.height()) > limit {
        image = image.thumbnail(limit, limit);
    }
    let data = image.into_rgba8();
    Some(SharedPixelBuffer::clone_from_slice(
        data.as_raw(),
        data.width(),
        data.height(),
    ))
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
