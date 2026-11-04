use std::sync::Arc;

/// The OpenType features that can be configured for a given font.
#[derive(Clone, Eq, PartialEq, Hash)]
pub struct FontFeatures(pub Arc<Vec<(String, u32)>>);

impl Default for FontFeatures {
    /// Shares one empty list: every text style starts from the default,
    /// and a new `Arc` for each was a few percent of a frame's allocations.
    fn default() -> Self {
        static NONE: std::sync::LazyLock<Arc<Vec<(String, u32)>>> =
            std::sync::LazyLock::new(Arc::default);
        Self(NONE.clone())
    }
}

impl FontFeatures {
    /// Get the tag name list of the font OpenType features
    /// only enabled or disabled features are returned
    pub fn tag_value_list(&self) -> &[(String, u32)] {
        self.0.as_slice()
    }
}

impl std::fmt::Debug for FontFeatures {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut debug = f.debug_struct("FontFeatures");
        for (tag, value) in self.tag_value_list() {
            debug.field(tag, value);
        }

        debug.finish()
    }
}
