//! Immutable layout keys travel with their worker-filled document index.
//! Displaced maps share complete Built/preview retirement and its bounded
//! queue's nonblocking caller-drop fallback.

use ev_draw::image::ImageKey;
use ev_live::RowBody;
use ev_live::row::document::Document;
use ev_live::row::model::BlockKind;
use rustc_hash::FxHashMap;

use crate::pictures::Pictures;

#[derive(Default)]
pub(super) struct DiagramKeys {
    pub(super) map: FxHashMap<u64, ImageKey>,
    #[cfg(test)]
    pub(super) built_on: Option<std::thread::ThreadId>,
    #[cfg(test)]
    dropped: Dropped,
}

impl DiagramKeys {
    pub(super) fn new(doc: &Document) -> Self {
        let mut keys = Self::default();
        #[cfg(test)]
        {
            keys.built_on = Some(std::thread::current().id());
        }
        for row in &doc.rows {
            if let RowBody::Text(block) = &*row.body
                && matches!(block.kind, BlockKind::Diagram { .. })
            {
                keys.map.insert(row.id.0, Pictures::layout_key(&block.text));
            }
        }
        keys
    }

    #[cfg(test)]
    pub(super) fn observe_drop(&mut self, sender: std::sync::mpsc::Sender<std::thread::ThreadId>) {
        self.dropped.0 = Some(sender);
    }
}

// the witness runs after the map's allocation has been destroyed.
#[cfg(test)]
#[derive(Default)]
struct Dropped(Option<std::sync::mpsc::Sender<std::thread::ThreadId>>);

#[cfg(test)]
impl Drop for Dropped {
    fn drop(&mut self) {
        if let Some(sender) = &self.0 {
            let _ = sender.send(std::thread::current().id());
        }
    }
}
