//! Event modeling frames, lanes, and inferred or explicit relationships.
mod parser;
mod render;
pub use parser::parse;
pub use render::draw;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Ui,
    Processor,
    Command,
    ReadModel,
    Event,
}

impl Kind {
    fn group(self) -> usize {
        match self {
            Self::Ui | Self::Processor => 0,
            Self::Command | Self::ReadModel => 1,
            Self::Event => 2,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lane {
    /// Pele's ordering key: group base (0, 100, 200), then namespaces in encounter order.
    pub index: usize,
    pub label: String,
    pub group: usize,
    pub namespace: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub id: String,
    pub kind: Kind,
    pub entity: String,
    pub name: String,
    pub lane: usize,
    pub reset: bool,
    pub data: Option<String>,
    pub data_type: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub frame: String,
    pub text: String,
    pub data_type: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Specification {
    pub frame: String,
    pub given: Vec<String>,
    pub when: Vec<String>,
    pub then: Vec<String>,
}
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Diagram {
    pub title: Option<String>,
    pub acc_title: Option<String>,
    pub acc_descr: Option<String>,
    pub frames: Vec<Frame>,
    pub lanes: Vec<Lane>,
    pub relations: Vec<(usize, usize)>,
    pub notes: Vec<Note>,
    pub specifications: Vec<Specification>,
    pub entities: Vec<String>,
}
