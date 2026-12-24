use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
    mpsc,
};

use chrono::{DateTime, Local};
use slint::{ComponentHandle, Image, Rgba8Pixel, SharedPixelBuffer};

use super::super::{
    YoutubeAccountAction as Action, YoutubeAccountStatus as Status, YoutubeCollection,
    YoutubeOptions,
};
use super::{
    AppWindow, YouTubeMusic, Youtube, YoutubeStatus, YoutubeTab as Tab, model, rows, show_error,
};
use crate::adapters::outbound::youtube_music::{
    Account, AccountError as Error, AccountRequest as Request, Collection, SearchError,
    SyncOptions, client_configured,
};

fn status(error: Error) -> Status {
    match error {
        Error::Configuration => Status::Configuration,
        Error::Browser => Status::Browser,
        Error::Denied => Status::Denied,
        Error::Timeout => Status::Timeout,
        Error::Expired => Status::Expired,
        Error::NoChannel => Status::NoChannel,
        Error::Unavailable => Status::Unavailable,
        Error::Limited => Status::Limited,
        Error::Invalid => Status::Invalid,
        Error::Keyring => Status::Keyring,
        Error::Storage => Status::Storage,
        Error::Cancelled => Status::Idle,
        Error::RevokeFailed => Status::RevokeFailed,
    }
}

fn item(entry: &Collection) -> YoutubeCollection {
    YoutubeCollection {
        id: entry.id.as_str().into(),
        title: entry.title.as_str().into(),
    }
}

fn show(view: &Youtube, provider: &YouTubeMusic, library: &Account, tab: Tab, id: &str) {
    view.set_tab(tab);
    view.set_songs(Default::default());
    view.set_thumbnails(Default::default());
    view.set_collections(Default::default());
    view.set_status(YoutubeStatus::Library);
    match tab {
        Tab::Likes => rows(view, provider, library.likes.items.clone()),
        Tab::Playlists | Tab::Subscriptions => {
            let entries = if tab == Tab::Playlists {
                &library.playlists
            } else {
                &library.subscriptions
            };
            view.set_collections(model(entries.items.iter().map(item).collect()));
        }
        Tab::Playlist => {
            let Some(entry) = library.playlists.items.iter().find(|p| p.id == id) else {
                return show(view, provider, library, Tab::Playlists, "");
            };
            view.set_playlist(item(entry));
            if let Some((key, songs)) = &library.opened
                && key == id
            {
                rows(view, provider, songs.items.clone());
            }
        }
        Tab::Linked => view.invoke_reset(),
    }
}

fn clear(view: &Youtube) {
    if view.get_connected()
        || view.get_tab() != Tab::Linked
        || view.get_status() == YoutubeStatus::Searching
    {
        view.invoke_reset();
    }
    view.set_connected(false);
    view.set_channel(Default::default());
    view.set_avatar(Default::default());
    view.set_synced(Default::default());
    view.set_sections(Default::default());
    view.set_options(YoutubeOptions {
        likes: true,
        playlists: true,
        subscriptions: true,
    });
}

fn profile(view: &Youtube, account: &Account) {
    view.set_connected(true);
    view.set_channel(account.channel.title.as_str().into());
    view.set_sections(YoutubeOptions {
        likes: account.options.likes,
        playlists: account.options.playlists,
        subscriptions: account.options.subscriptions,
    });
    let avatar = if account.avatar.len() == 48 * 48 * 4 {
        Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(
            &account.avatar,
            48,
            48,
        ))
    } else {
        Image::default()
    };
    view.set_avatar(avatar);
    let time = DateTime::from_timestamp(account.synced, 0)
        .filter(|_| account.synced > 0)
        .map(|time| {
            time.with_timezone(&Local)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_default();
    view.set_synced(time.into());
}

fn visible_tab(tab: Tab, account: &Account) -> Tab {
    let options = account.options;
    match tab {
        Tab::Likes if options.likes => tab,
        Tab::Playlists if options.playlists => tab,
        Tab::Playlist if options.playlists && account.opened.is_some() => tab,
        Tab::Playlist if options.playlists => Tab::Playlists,
        Tab::Subscriptions if options.subscriptions => tab,
        _ if options.likes => Tab::Likes,
        _ if options.playlists => Tab::Playlists,
        _ => Tab::Subscriptions,
    }
}

fn open(url: &str) {
    if let Err(e) = webbrowser::open(url) {
        show_error(e.to_string());
    }
}

enum Job {
    Account(Request),
    Search { query: String, signed_in: bool },
}

pub(super) fn bind(
    ui: &AppWindow,
    provider: &YouTubeMusic,
    searches: Arc<AtomicU64>,
) -> impl Fn(u64, String, bool) -> bool + use<> {
    let view = ui.global::<Youtube>();
    view.set_configured(client_configured());
    let library = Arc::new(Mutex::new(None::<Account>));
    let cache = library.clone();
    let links = provider.clone();
    let weak = ui.as_weak();
    view.on_browse(move |tab, id| {
        let ui = weak.unwrap();
        let view = ui.global::<Youtube>();
        if !view.get_active()
            || view.get_saving()
            || (tab == Tab::Playlist && view.get_account_busy())
        {
            return;
        }
        view.invoke_reset();
        if tab != Tab::Linked
            && let Some(account) = cache.lock().unwrap().as_ref()
        {
            show(&view, &links, account, tab, &id);
        }
        if view.get_tab() == Tab::Playlist {
            view.invoke_account(Action::Playlist);
        }
    });
    let cache = library.clone();
    let weak = ui.as_weak();
    view.on_open_collection(move |id| {
        let ui = weak.unwrap();
        let view = ui.global::<Youtube>();
        if !view.get_active() || !view.get_connected() {
            return;
        }
        let playlist = view.get_tab() != Tab::Subscriptions;
        let url = cache.lock().unwrap().as_ref().and_then(|account| {
            let list = if playlist {
                &account.playlists
            } else {
                &account.subscriptions
            };
            list.items
                .iter()
                .find(|p| p.id == id.as_str())?
                .url(playlist)
        });
        if let Some(url) = url {
            open(&url);
        }
    });

    let generation = Arc::new(AtomicU64::new(0));
    let token = generation.clone();
    let (tx, rx) = mpsc::channel::<(u64, Job)>();
    let weak = ui.as_weak();
    let links = provider.clone();
    let cache = library.clone();
    std::thread::spawn(move || {
        let mut service = links.account_service();
        for (version, job) in rx {
            let request = match job {
                Job::Account(request) => request,
                Job::Search { query, signed_in } => {
                    let current = || searches.load(Ordering::Acquire) == version;
                    if !current() {
                        continue;
                    }
                    let result = service.search(&query, signed_in, &current);
                    let searches = searches.clone();
                    let links = links.clone();
                    let cache = cache.clone();
                    let _ = weak.upgrade_in_event_loop(move |ui| {
                        let view = ui.global::<Youtube>();
                        if !view.get_active() || searches.load(Ordering::Acquire) != version {
                            return;
                        }
                        match result {
                            Ok(songs) => {
                                rows(&view, &links, songs);
                                view.set_status(YoutubeStatus::Results);
                            }
                            Err(SearchError::Expired) => {
                                clear(&view);
                                *cache.lock().unwrap() = None;
                                view.set_account_status(Status::Expired);
                            }
                            Err(SearchError::Account(error)) => {
                                view.invoke_reset();
                                view.set_account_status(status(error));
                            }
                            Err(SearchError::Denied) => view.set_status(YoutubeStatus::Denied),
                            Err(SearchError::SignIn) => view.set_status(YoutubeStatus::SignIn),
                            Err(SearchError::Unavailable) => {
                                view.set_status(YoutubeStatus::Unavailable)
                            }
                            Err(SearchError::RateLimited) => {
                                view.set_status(YoutubeStatus::Limited)
                            }
                            Err(SearchError::InvalidResponse) => {
                                view.set_status(YoutubeStatus::Invalid)
                            }
                            Err(SearchError::InvalidLink) => {
                                view.set_status(YoutubeStatus::BadLink)
                            }
                        }
                    });
                    continue;
                }
            };
            let current = || token.load(Ordering::Acquire) == version;
            let initial = matches!(request, Request::Restore | Request::Connect(..));
            let browsing = matches!(request, Request::Playlist(_));
            let result = service.run(request, &current);
            let token = token.clone();
            let cache = cache.clone();
            let links = links.clone();
            let _ = weak.upgrade_in_event_loop(move |ui| {
                let view = ui.global::<Youtube>();
                if !view.get_active() || token.load(Ordering::Acquire) != version {
                    return;
                }
                view.set_account_status(Status::Idle);
                match result {
                    Ok(Some(account)) => {
                        profile(&view, &account);
                        if !browsing {
                            view.set_options(view.get_sections());
                        }
                        if view.get_query().is_empty() && (initial || view.get_tab() != Tab::Linked)
                        {
                            let tab = if initial { Tab::Likes } else { view.get_tab() };
                            show(
                                &view,
                                &links,
                                &account,
                                visible_tab(tab, &account),
                                &view.get_playlist().id,
                            );
                        }
                        *cache.lock().unwrap() = Some(account);
                    }
                    Ok(None) => clear(&view),
                    Err(error) => {
                        if error == Error::Expired {
                            clear(&view);
                            *cache.lock().unwrap() = None;
                        }
                        view.set_account_status(status(error));
                    }
                }
            });
        }
    });

    let submit = tx.clone();
    let weak = ui.as_weak();
    view.on_account(move |action| {
        let ui = weak.unwrap();
        let view = ui.global::<Youtube>();
        if action == Action::Restore || action == Action::Disconnect {
            generation.fetch_add(1, Ordering::Release);
            clear(&view);
            *library.lock().unwrap() = None;
            view.set_account_status(Status::Idle);
        }
        if !view.get_active() {
            return;
        }
        let options = view.get_options();
        let options = SyncOptions {
            likes: options.likes,
            playlists: options.playlists,
            subscriptions: options.subscriptions,
        };
        let (request, state) = match action {
            Action::Permissions => return open("https://myaccount.google.com/permissions"),
            Action::Cancel => {
                generation.fetch_add(1, Ordering::Release);
                view.set_account_status(Status::Idle);
                return;
            }
            _ if view.get_account_busy() => return,
            Action::Restore => (Request::Restore, Status::Restoring),
            Action::Disconnect => (Request::Disconnect, Status::Disconnecting),
            Action::Connect if !view.get_connected() && view.get_configured() => {
                (Request::Connect(options), Status::Connecting)
            }
            Action::Sync if view.get_connected() => (Request::Sync(options), Status::Syncing),
            Action::Playlist if view.get_connected() => (
                Request::Playlist(view.get_playlist().id.to_string()),
                Status::Syncing,
            ),
            _ => return,
        };
        view.set_account_status(state);
        let version = generation.fetch_add(1, Ordering::AcqRel) + 1;
        if tx.send((version, Job::Account(request))).is_err() {
            view.set_account_status(Status::Unavailable);
        }
    });
    view.invoke_account(Action::Restore);
    move |version, query, signed_in| {
        submit
            .send((version, Job::Search { query, signed_in }))
            .is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::{
        inbound::desktop::{
            CatalogInfo, LibraryTab, Music, Nav, Screen, SettingsTab, tests::test_window,
        },
        outbound::youtube_music::Song,
    };
    use slint::Model;

    #[test]
    fn connected_library_shows_the_selected_channel_and_clears_private_views_on_sign_out() {
        let ui = test_window();
        let dir = tempfile::tempdir().unwrap();
        let provider = YouTubeMusic::new(dir.path());
        let view = ui.global::<Youtube>();
        let nav = ui.global::<Nav>();
        view.set_active(true);
        view.set_source("youtube-music".into());
        ui.global::<Music>().set_catalogs(model(vec![CatalogInfo {
            source: view.get_source(),
            name: "YouTube Music".into(),
            active: true,
            timeout: 120,
        }]));
        let weak = ui.as_weak();
        let links = provider.clone();
        view.on_reset(move || super::super::linked(&weak.unwrap().global::<Youtube>(), &links));
        let mut account = Account::default();
        account.channel.title = "Mi canal".into();
        account.avatar = vec![255; 48 * 48 * 4];
        account.likes.items.push(Song {
            id: "abc-def_G12".into(),
            title: "Río".into(),
            artist: "Duo".into(),
            album: String::new(),
            thumbnail: String::new(),
        });
        account.playlists.items.push(Collection {
            title: "Privada".into(),
            id: "PL1".into(),
        });
        profile(&view, &account);
        slint::select_bundled_translation("es").unwrap();
        nav.set_onboarding_step(-1);
        nav.invoke_go(Screen::Settings);
        nav.set_settings_tab(SettingsTab::Sources);
        ui.show().unwrap();
        ui.window().set_size(slint::LogicalSize::new(960., 640.));
        ui.window().take_snapshot().unwrap();
        assert_eq!(view.get_channel(), "Mi canal");
        assert_eq!(view.get_avatar().size().width, 48);
        nav.invoke_go(Screen::Library);
        nav.set_library_tab(LibraryTab::Youtube);
        show(&view, &provider, &account, Tab::Likes, "");
        ui.window().take_snapshot().unwrap();
        assert_eq!(view.get_songs().row_data(0).unwrap().title, "Río");
        show(&view, &provider, &account, Tab::Playlists, "");
        ui.window().take_snapshot().unwrap();
        assert_eq!(view.get_collections().row_data(0).unwrap().title, "Privada");
        assert_eq!(view.get_songs().row_count(), 0);
        view.set_account_status(Status::Expired);
        assert_eq!(
            view.get_account_message(),
            "El acceso ha caducado. Vuelve a iniciar sesión."
        );
        clear(&view);
        assert!(!view.get_connected());
        assert_eq!(view.get_collections().row_count(), 0);
        assert!(view.get_channel().is_empty());
        assert_eq!(view.get_avatar().size().width, 0);
    }
}
