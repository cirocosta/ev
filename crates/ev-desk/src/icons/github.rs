//! Composed Octocat marks for the tool gutter. The badge is an unringed
//! action stroke in a transparent cutout; both parts share a palette slot.

use ev_live::row::GithubGlyph::{
    self, Body, Checks, Comment, CommentEdit, Diff, Discussion, Edit, InlineComment, Issue,
    IssueLabels, Label, ListIssues, ListPulls, Log, Merge, OpenIssue, OpenPull, Pull, PullLabels,
    Ready, Receipt, Reply, Review, Search, Thread, Watch,
};

macro_rules! badge {
    ($d:literal) => {
        concat!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20.5 20.5">"#,
            r#"<defs><clipPath id="cut"><path clip-rule="evenodd" d="M0 0H20.5V20.5H0Z M14.9 8.9a6 6 0 1 0 0 12 6 6 0 1 0 0-12Z"/></clipPath></defs>"#,
            r#"<path clip-path="url(#cut)" d=""#,
            include_str!("../../assets/icons/github-octocat.path"),
            r#""/><path transform="translate(9.85 9.85) scale(.63)" fill="none" stroke="black" stroke-width="2.35" stroke-linecap="round" stroke-linejoin="round" d=""#,
            $d,
            r#""/></svg>"#,
        )
    };
}

// The paths share a 16-unit grid, scaled to the corner of the mark.
// Keep a broad silhouette, especially when two families have similar symbols.
pub(super) const SOURCES: &[(GithubGlyph, &str)] = &[
    (
        Search,
        badge!("M6.5 2.5a4 4 0 1 0 0 8 4 4 0 0 0 0-8z m3 7 4 4"),
    ),
    (
        ListIssues,
        badge!("M3.5 4.5a2.5 2.5 0 1 0 0 5 2.5 2.5 0 0 0 0-5z M8 7h6M4 12.5h10"),
    ),
    (
        ListPulls,
        badge!("M3 3.5v9m3-8v1c0 2-1 3-3 3M9.5 4h4.5M9.5 8h4.5m-4.5 4h4.5"),
    ),
    (
        Pull,
        badge!(
            "M4 5.5v5m7.5-5c0 2-1 3-3.5 3H4 M4 2.5a1.5 1.5 0 1 0 0 3 1.5 1.5 0 0 0 0-3z M4 10.5a1.5 1.5 0 1 0 0 3 1.5 1.5 0 0 0 0-3z M11.5 2.5a1.5 1.5 0 1 0 0 3 1.5 1.5 0 0 0 0-3z"
        ),
    ),
    (
        Issue,
        badge!("M8 2.2a5.8 5.8 0 1 0 0 11.6 5.8 5.8 0 1 0 0-11.6z M8 8h.01"),
    ),
    (Body, badge!("M3 4h10M3 8h10M3 12h6")),
    (Diff, badge!("M2.5 10V2.5h7 M6.5 6.5H13V14H6.5z")),
    (Checks, badge!("M1.7 8h3l2-4.8 2.6 9.4 2-4.6h3")),
    (Log, badge!("m2.5 4 4 4-4 4 M9 12h4.5")),
    (
        Watch,
        badge!("M1.5 8S4 3.5 8 3.5 14.5 8 14.5 8 12 12.5 8 12.5 1.5 8 1.5 8z M8 8h.01"),
    ),
    (Receipt, badge!("M4 2h8v12l-4-2-4 2z M6.8 6h2.4M6.8 9h2.4")),
    (Discussion, badge!("M2 3h12v8H6l-4 2.5z")),
    (Comment, badge!("m2 3 12 5-12 5 2-5zM4 8h7")),
    (
        Edit,
        badge!("M3 10.5 10.5 3a1.8 1.8 0 0 1 2.5 2.5L5.5 13l-3 .5z"),
    ),
    (
        CommentEdit,
        badge!("M2 4h5M2 8h3m-3 4h1m3-1.5L12 5l2 2-5 5-3 .5z"),
    ),
    (InlineComment, badge!("M2 4h6M2 8h3m-3 4h6m4-7v6M9 8h6")),
    (Reply, badge!("m6 4-4 4 4 4m-4-4h7a4 4 0 0 1 4 4v1")),
    (Review, badge!("M6 4H4v10h8V4h-2 M6 2h4v4H6z M6.8 9h2.4")),
    (Thread, badge!("M2 5h11m-3-3 3 3-3 3M14 11H3m3-3-3 3 3 3")),
    (OpenPull, badge!("M8 2.5v11M2.5 8h11")),
    (
        OpenIssue,
        badge!("M8 2a6 6 0 1 0 0 12 6 6 0 0 0 0-12z M8 5.5v5M5.5 8h5"),
    ),
    (Ready, badge!("M3.5 14V2.5h8.5l-2 3 2 3H3.5")),
    (
        Merge,
        badge!("M3 3v.5c0 2.5 2 4.5 5 4.5m5-5v.5C13 6 11 8 8 8m0 0v6"),
    ),
    (Label, badge!("M2 2.5h5.5l6.5 6.5-4.5 4.5L2 6zM5 5.4h.01")),
    (
        IssueLabels,
        badge!("M9 4 7 2H2v4l4 4m2 1.2 4-4 2 2-4 4-2.5.5z"),
    ),
    (PullLabels, badge!("M10 5 7 2H2v4l4 4m5-3v7m-3.5-3.5h7")),
];
