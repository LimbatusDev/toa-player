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

use super::{AppWindow, Music, Youtube};
use crate::adapters::outbound::youtube_music::video_thumbnail;

#[derive(Clone, Copy)]
pub(super) enum Artwork {
    Albums,
    Scan,
    Playing,
    Youtube,
}

#[derive(Clone)]
enum Source {
    Local(Cover),
    Video(String),
}

impl Artwork {
    pub fn model(self, ui: &AppWindow, covers: Vec<Option<Cover>>) -> ModelRc<Image> {
        self.images(
            ui,
            covers.into_iter().map(|c| c.map(Source::Local)).collect(),
        )
    }

    pub fn videos(ui: &AppWindow, urls: impl Iterator<Item = String>) -> ModelRc<Image> {
        let covers = urls
            .map(|url| (!url.is_empty()).then_some(Source::Video(url)))
            .collect();
        Self::Youtube.images(ui, covers)
    }

    fn images(self, ui: &AppWindow, covers: Vec<Option<Source>>) -> ModelRc<Image> {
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
    waiting: Vec<usize>,
    request: Arc<()>,
    image: Image,
}

struct Covers {
    ui: slint::Weak<AppWindow>,
    target: Artwork,
    covers: Vec<Option<Source>>,
    cache: RefCell<VecDeque<Entry>>,
    notify: ModelNotify,
    worker: OnceCell<mpsc::Sender<(Weak<()>, Source)>>,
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
        // Repeated videos in a playlist share the request and decoded image.
        if let Some(index) = cache.iter().position(|item| {
            item.row == row
                || matches!((cover, &self.covers[item.row]),
                    (Source::Video(url), Some(Source::Video(other))) if url == other)
        }) {
            let mut entry = cache.remove(index).unwrap();
            if entry.row != row && entry.image.size().width == 0 && !entry.waiting.contains(&row) {
                entry.waiting.push(row);
            }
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
            waiting: Vec::new(),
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
        let http = OnceCell::new();
        for (request, cover) in rx {
            if request.strong_count() == 0 {
                continue;
            }
            let pixels = match cover {
                Source::Local(cover) => decode(&cover, !matches!(target, Artwork::Playing)),
                Source::Video(url) => {
                    let agent = http.get_or_init(|| {
                        ureq::Agent::config_builder()
                            .timeout_global(Some(std::time::Duration::from_secs(5)))
                            .build()
                            .into()
                    });
                    video_thumbnail(agent, &url).map(|data| {
                        SharedPixelBuffer::clone_from_slice(
                            data.as_raw(),
                            data.width(),
                            data.height(),
                        )
                    })
                }
            };
            let Some(pixels) = pixels else {
                continue;
            };
            let _ = ui.upgrade_in_event_loop(move |ui| {
                let Some(request) = request.upgrade() else {
                    return;
                };
                let music = ui.global::<Music>();
                let model = match target {
                    Artwork::Albums => music.get_artwork(),
                    Artwork::Scan => music.get_scan_covers(),
                    Artwork::Playing => music.get_current_artwork(),
                    Artwork::Youtube => ui.global::<Youtube>().get_thumbnails(),
                };
                let Some(model) = model.as_any().downcast_ref::<Covers>() else {
                    return;
                };
                let mut cache = model.cache.borrow_mut();
                if let Some(entry) = cache.iter_mut().find(|e| Arc::ptr_eq(&request, &e.request)) {
                    entry.image = Image::from_rgba8(pixels);
                    let row = entry.row;
                    let waiting = std::mem::take(&mut entry.waiting);
                    drop(cache);
                    model.notify.row_changed(row);
                    for other in waiting {
                        model.notify.row_changed(other);
                    }
                }
            });
        }
    });
    tx
}

fn decode(cover: &Cover, thumbnail: bool) -> Option<SharedPixelBuffer<Rgba8Pixel>> {
    let mut image = cover
        .thumbnail
        .as_ref()
        .filter(|_| thumbnail)
        .and_then(|p| image::open(p).ok())
        .or_else(|| image::open(&cover.path).ok())?;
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
fn repeated_youtube_thumbnails_share_one_pending_request() {
    let ui = super::tests::test_window();
    let images = Artwork::videos(&ui, ["a", "b", "a"].into_iter().map(str::to_owned));
    let covers = images.as_any().downcast_ref::<Covers>().unwrap();
    let (tx, rx) = mpsc::channel();
    covers.worker.set(tx).unwrap();
    for i in [0, 1, 2, 2] {
        images.row_data(i).unwrap();
    }
    assert_eq!(rx.try_iter().count(), 2);
    assert_eq!(covers.cache.borrow().front().unwrap().waiting, [2]);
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
