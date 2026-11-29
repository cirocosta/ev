//! A ready diagram's pose and pixels, shared by the feed and the Markdown
//! preview, inline and expanded: where it is panned and zoomed
//! ([`pose`], [`viewport`]), the sharper tiles drawn as it settles
//! ([`refine`]), and how far the picture store got with each
//! ([`observe`]).

pub(crate) mod observe;
pub(crate) mod pose;
pub(crate) mod refine;
pub(crate) mod viewport;
