//! Application core: settings, storage, Spotify Web API, artwork, lyrics.
//! Nothing in here knows about the UI toolkit.

pub mod art;
pub mod catalog;
pub mod config;
pub mod devices;
pub mod library;
pub mod lyrics;
pub mod metastore;
#[cfg(not(target_os = "android"))]
pub mod migrate;
pub mod model;
pub mod native;
pub mod pairing;
pub mod recommend;
pub mod spotify_api;
pub mod webcache;
pub mod writes;
pub mod youtube;
