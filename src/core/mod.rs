//! Application core: settings, storage, Spotify Web API, artwork, lyrics.
//! Nothing in here knows about the UI toolkit.

pub mod art;
#[cfg(not(target_os = "android"))]
pub mod browsers;
pub mod catalog;
pub mod config;
pub mod devices;
pub mod jam;
pub mod library;
pub mod likes;
pub mod lyrics;
pub mod metastore;
#[cfg(target_os = "linux")]
pub mod migrate;
pub mod model;
pub mod m3u;
pub mod mp3;
pub mod native;
pub mod net;
pub mod pairing;
pub mod puzzle;
pub mod recommend;
pub mod scaccount;
pub mod sorting;
pub mod soundcloud;
pub mod spotify_api;
pub mod tune;
pub mod webcache;
pub mod wrapped;
pub mod writes;
pub mod youtube;
pub mod ytaccount;
