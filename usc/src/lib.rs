#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )
)]

pub mod app;
pub mod audio;
pub mod lyrics;
pub mod media;
pub mod romaji;
pub mod song;
pub mod stems;
pub mod tapping;
