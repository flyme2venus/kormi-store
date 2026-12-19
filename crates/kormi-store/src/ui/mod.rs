//! Screen renderers. Each module declares CPUI widgets from borrowed state and pushes
//! [`Action`](crate::actions::Action) values; none of them performs I/O or spawns threads.

pub mod account;
pub mod charts;
pub mod details;
pub mod explore;
pub mod issues;
pub mod library;
pub mod lists;
pub mod profile;
pub mod reviews;
pub mod search;
pub mod shell;
pub mod sources;
pub mod starred;
pub mod tweaks;
pub mod widgets;

use crate::theme::MangaPalette;

/// Visual context for one frame: the active Manga palette (ink, papers, accent, hard shadows).
#[derive(Clone, Copy)]
pub struct UiCtx {
    pub palette: MangaPalette,
}
