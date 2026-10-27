//! Lays out random trees with this crate and with taffy 0.9 and requires
//! the same boxes and the same measure calls, in the same order.

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::float_cmp,
    clippy::too_many_lines,
    clippy::range_plus_one
)]

use ev_gui_layout::style::{
    AlignContent, AlignItems, Dimension, Display, FlexDirection, FlexWrap, LengthPercentage,
    Overflow, Position,
};
use ev_gui_layout::{AvailableSpace, LayoutTree, NodeId, Point, Rect, Size, Style};

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    fn chance(&mut self, percent: u64) -> bool {
        self.below(100) < percent
    }

    /// A length with a fractional part, as scaled pixels have.
    fn length(&mut self, max: u64) -> f32 {
        self.below(max * 4) as f32 / 4. + if self.chance(30) { 0.37 } else { 0. }
    }

    fn pick<T: Copy>(&mut self, items: &[T]) -> T {
        items[self.below(items.len() as u64) as usize]
    }
}

fn dimension(rng: &mut Rng, auto: u64, max: u64) -> Dimension {
    match rng.below(100) {
        n if n < auto => Dimension::Auto,
        n if n < auto + (100 - auto) * 3 / 4 => Dimension::Length(rng.length(max)),
        _ => Dimension::Percent(rng.below(101) as f32 / 100.),
    }
}

fn length_percentage(rng: &mut Rng, zero: u64, max: u64) -> LengthPercentage {
    match rng.below(100) {
        n if n < zero => LengthPercentage::Length(0.),
        n if n < 92 => LengthPercentage::Length(rng.length(max)),
        _ => LengthPercentage::Percent(rng.below(30) as f32 / 100.),
    }
}

const ALIGN_ITEMS: [AlignItems; 7] = [
    AlignItems::Start,
    AlignItems::End,
    AlignItems::FlexStart,
    AlignItems::FlexEnd,
    AlignItems::Center,
    AlignItems::Baseline,
    AlignItems::Stretch,
];

const ALIGN_CONTENT: [AlignContent; 9] = [
    AlignContent::Start,
    AlignContent::End,
    AlignContent::FlexStart,
    AlignContent::FlexEnd,
    AlignContent::Center,
    AlignContent::Stretch,
    AlignContent::SpaceBetween,
    AlignContent::SpaceEvenly,
    AlignContent::SpaceAround,
];

fn random_style(rng: &mut Rng) -> Style {
    let mut s = Style::DEFAULT;
    s.display = match rng.below(100) {
        n if n < 45 => Display::Block,
        n if n < 96 => Display::Flex,
        _ => Display::None,
    };
    s.position = if rng.chance(10) {
        Position::Absolute
    } else {
        Position::Relative
    };
    let overflow = [
        Overflow::Visible,
        Overflow::Visible,
        Overflow::Clip,
        Overflow::Hidden,
        Overflow::Scroll,
    ];
    s.overflow = Point {
        x: rng.pick(&overflow),
        y: rng.pick(&overflow),
    };
    s.flex_direction = rng.pick(&[
        FlexDirection::Row,
        FlexDirection::Row,
        FlexDirection::Column,
        FlexDirection::Column,
        FlexDirection::RowReverse,
        FlexDirection::ColumnReverse,
    ]);
    s.flex_wrap = rng.pick(&[
        FlexWrap::NoWrap,
        FlexWrap::NoWrap,
        FlexWrap::Wrap,
        FlexWrap::WrapReverse,
    ]);
    s.align_items = rng.chance(50).then(|| rng.pick(&ALIGN_ITEMS));
    s.align_self = rng.chance(25).then(|| rng.pick(&ALIGN_ITEMS));
    s.align_content = rng.chance(20).then(|| rng.pick(&ALIGN_CONTENT));
    s.justify_content = rng.chance(40).then(|| rng.pick(&ALIGN_CONTENT));
    if rng.chance(20) {
        s.inset = Rect {
            left: dimension(rng, 60, 40),
            right: dimension(rng, 70, 40),
            top: dimension(rng, 60, 40),
            bottom: dimension(rng, 70, 40),
        };
    }
    s.size = Size {
        width: dimension(rng, 60, 300),
        height: dimension(rng, 65, 200),
    };
    s.min_size = Size {
        width: if rng.chance(25) {
            Dimension::Length(0.)
        } else {
            dimension(rng, 85, 120)
        },
        height: if rng.chance(15) {
            Dimension::Length(0.)
        } else {
            dimension(rng, 88, 80)
        },
    };
    s.max_size = Size {
        width: dimension(rng, 85, 400),
        height: dimension(rng, 90, 300),
    };
    if rng.chance(5) {
        s.aspect_ratio = Some(rng.pick(&[0.5, 1., 1.5, 16. / 9.]));
    }
    s.margin = Rect {
        left: margin(rng),
        right: margin(rng),
        top: margin(rng),
        bottom: margin(rng),
    };
    s.padding = Rect {
        left: length_percentage(rng, 60, 16),
        right: length_percentage(rng, 60, 16),
        top: length_percentage(rng, 60, 16),
        bottom: length_percentage(rng, 60, 16),
    };
    s.border = Rect {
        left: length_percentage(rng, 85, 3),
        right: length_percentage(rng, 85, 3),
        top: length_percentage(rng, 85, 3),
        bottom: length_percentage(rng, 85, 3),
    };
    s.gap = Size {
        width: length_percentage(rng, 50, 12),
        height: length_percentage(rng, 50, 12),
    };
    s.flex_basis = dimension(rng, 75, 200);
    s.flex_grow = rng.pick(&[0., 0., 0., 1., 1., 2., 0.5]);
    s.flex_shrink = rng.pick(&[1., 1., 1., 0., 0.5, 2.]);
    s
}

fn margin(rng: &mut Rng) -> Dimension {
    match rng.below(100) {
        n if n < 65 => Dimension::Length(0.),
        n if n < 85 => Dimension::Length(rng.length(12) - if rng.chance(15) { 6. } else { 0. }),
        n if n < 93 => Dimension::Auto,
        _ => Dimension::Percent(rng.below(20) as f32 / 100.),
    }
}

/// A node of the generated tree, mirrored in both engines.
struct Spec {
    style: Style,
    /// For a measured leaf: the widths of its words.
    words: Option<Vec<f32>>,
    children: Vec<Spec>,
}

fn random_spec(rng: &mut Rng, depth: u32) -> Spec {
    let style = random_style(rng);
    let leaf = depth >= 5 || rng.chance(if depth == 0 { 0 } else { 35 });
    if leaf {
        let words = rng.chance(75).then(|| {
            (0..1 + rng.below(12))
                .map(|_| 8. + rng.length(60))
                .collect()
        });
        return Spec {
            style,
            words,
            children: Vec::new(),
        };
    }
    let count = rng.below(6);
    Spec {
        style,
        words: None,
        children: (0..count).map(|_| random_spec(rng, depth + 1)).collect(),
    }
}

/// A paragraph that remembers its last answer the way ev's text does:
/// asked without a wrap width, it repeats the size it last computed.
#[derive(Clone, Default)]
struct Paragraph {
    size: Option<Size<f32>>,
    wrap: Option<f32>,
}

const LINE: f32 = 17.5;

fn measure(
    words: &[f32],
    state: &mut Paragraph,
    known: Size<Option<f32>>,
    avail: Size<AvailableSpace>,
) -> Size<f32> {
    let wrap = known.width.or(match avail.width {
        AvailableSpace::Definite(w) => Some(w),
        _ => None,
    });
    if let Some(size) = state.size
        && (wrap.is_none() || wrap == state.wrap)
    {
        return size;
    }
    let (mut lines, mut line, mut widest) = (1, 0.0_f32, 0.0_f32);
    for &word in words {
        if let Some(wrap) = wrap
            && line > 0.
            && line + word > wrap
        {
            widest = widest.max(line);
            lines += 1;
            line = 0.;
        }
        line += word + 4.;
    }
    widest = widest.max(line);
    let size = Size {
        width: widest,
        height: lines as f32 * LINE,
    };
    state.size = Some(size);
    state.wrap = wrap;
    size
}

/// A measure call: the leaf, its known sizes and its available space.
/// Floats compare with `==`, so -0 matches 0 as it does in the engines.
type Call = (u32, [Option<f32>; 2], [(u8, f32); 2]);

fn space(space: AvailableSpace) -> (u8, f32) {
    match space {
        AvailableSpace::Definite(value) => (0, value),
        AvailableSpace::MinContent => (1, 0.),
        AvailableSpace::MaxContent => (2, 0.),
    }
}

fn to_taffy(s: &Style) -> taffy::Style {
    use taffy::style::{Dimension as TD, LengthPercentage as TLP, LengthPercentageAuto as TLPA};
    let d = |d: Dimension| match d {
        Dimension::Auto => TD::auto(),
        Dimension::Length(l) => TD::length(l),
        Dimension::Percent(p) => TD::percent(p),
    };
    let lpa = |d: Dimension| match d {
        Dimension::Auto => TLPA::auto(),
        Dimension::Length(l) => TLPA::length(l),
        Dimension::Percent(p) => TLPA::percent(p),
    };
    let lp = |d: LengthPercentage| match d {
        LengthPercentage::Length(l) => TLP::length(l),
        LengthPercentage::Percent(p) => TLP::percent(p),
    };
    let align_items = |a: AlignItems| match a {
        AlignItems::Start => taffy::AlignItems::Start,
        AlignItems::End => taffy::AlignItems::End,
        AlignItems::FlexStart => taffy::AlignItems::FlexStart,
        AlignItems::FlexEnd => taffy::AlignItems::FlexEnd,
        AlignItems::Center => taffy::AlignItems::Center,
        AlignItems::Baseline => taffy::AlignItems::Baseline,
        AlignItems::Stretch => taffy::AlignItems::Stretch,
    };
    let align_content = |a: AlignContent| match a {
        AlignContent::Start => taffy::AlignContent::Start,
        AlignContent::End => taffy::AlignContent::End,
        AlignContent::FlexStart => taffy::AlignContent::FlexStart,
        AlignContent::FlexEnd => taffy::AlignContent::FlexEnd,
        AlignContent::Center => taffy::AlignContent::Center,
        AlignContent::Stretch => taffy::AlignContent::Stretch,
        AlignContent::SpaceBetween => taffy::AlignContent::SpaceBetween,
        AlignContent::SpaceEvenly => taffy::AlignContent::SpaceEvenly,
        AlignContent::SpaceAround => taffy::AlignContent::SpaceAround,
    };
    let overflow = |o: Overflow| match o {
        Overflow::Visible => taffy::Overflow::Visible,
        Overflow::Clip => taffy::Overflow::Clip,
        Overflow::Hidden => taffy::Overflow::Hidden,
        Overflow::Scroll => taffy::Overflow::Scroll,
    };
    taffy::Style {
        display: match s.display {
            Display::Block => taffy::Display::Block,
            Display::Flex => taffy::Display::Flex,
            Display::None => taffy::Display::None,
        },
        position: match s.position {
            Position::Relative => taffy::Position::Relative,
            Position::Absolute => taffy::Position::Absolute,
        },
        overflow: taffy::Point {
            x: overflow(s.overflow.x),
            y: overflow(s.overflow.y),
        },
        flex_direction: match s.flex_direction {
            FlexDirection::Row => taffy::FlexDirection::Row,
            FlexDirection::Column => taffy::FlexDirection::Column,
            FlexDirection::RowReverse => taffy::FlexDirection::RowReverse,
            FlexDirection::ColumnReverse => taffy::FlexDirection::ColumnReverse,
        },
        flex_wrap: match s.flex_wrap {
            FlexWrap::NoWrap => taffy::FlexWrap::NoWrap,
            FlexWrap::Wrap => taffy::FlexWrap::Wrap,
            FlexWrap::WrapReverse => taffy::FlexWrap::WrapReverse,
        },
        align_items: s.align_items.map(align_items),
        align_self: s.align_self.map(align_items),
        align_content: s.align_content.map(align_content),
        justify_content: s.justify_content.map(align_content),
        inset: taffy::Rect {
            left: lpa(s.inset.left),
            right: lpa(s.inset.right),
            top: lpa(s.inset.top),
            bottom: lpa(s.inset.bottom),
        },
        size: taffy::Size {
            width: d(s.size.width),
            height: d(s.size.height),
        },
        min_size: taffy::Size {
            width: d(s.min_size.width),
            height: d(s.min_size.height),
        },
        max_size: taffy::Size {
            width: d(s.max_size.width),
            height: d(s.max_size.height),
        },
        aspect_ratio: s.aspect_ratio,
        margin: taffy::Rect {
            left: lpa(s.margin.left),
            right: lpa(s.margin.right),
            top: lpa(s.margin.top),
            bottom: lpa(s.margin.bottom),
        },
        padding: taffy::Rect {
            left: lp(s.padding.left),
            right: lp(s.padding.right),
            top: lp(s.padding.top),
            bottom: lp(s.padding.bottom),
        },
        border: taffy::Rect {
            left: lp(s.border.left),
            right: lp(s.border.right),
            top: lp(s.border.top),
            bottom: lp(s.border.bottom),
        },
        gap: taffy::Size {
            width: lp(s.gap.width),
            height: lp(s.gap.height),
        },
        flex_basis: d(s.flex_basis),
        flex_grow: s.flex_grow,
        flex_shrink: s.flex_shrink,
        ..Default::default()
    }
}

struct Both {
    ours: LayoutTree,
    theirs: taffy::TaffyTree<u32>,
    /// Each node in creation order, in both trees.
    nodes: Vec<(NodeId, taffy::NodeId)>,
    paragraphs: Vec<Vec<f32>>,
}

impl Both {
    fn build(&mut self, spec: &Spec) -> (NodeId, taffy::NodeId) {
        let children: Vec<_> = spec
            .children
            .iter()
            .map(|child| self.build(child))
            .collect();
        let ours_children: Vec<_> = children.iter().map(|c| c.0).collect();
        let theirs_children: Vec<_> = children.iter().map(|c| c.1).collect();
        let style = spec.style;
        let pair = match &spec.words {
            Some(words) if spec.children.is_empty() => {
                let id = self.paragraphs.len() as u32;
                self.paragraphs.push(words.clone());
                (
                    self.ours.new_measured(id, |s| *s = style),
                    self.theirs
                        .new_leaf_with_context(to_taffy(&style), id)
                        .unwrap(),
                )
            }
            _ => (
                self.ours.new_node(&ours_children, |s| *s = style),
                self.theirs
                    .new_with_children(to_taffy(&style), &theirs_children)
                    .unwrap(),
            ),
        };
        self.nodes.push(pair);
        pair
    }
}

fn random_space(rng: &mut Rng) -> Size<AvailableSpace> {
    let axis = |rng: &mut Rng| match rng.below(10) {
        0 => AvailableSpace::MinContent,
        1 => AvailableSpace::MaxContent,
        _ => AvailableSpace::Definite(rng.length(900)),
    };
    Size {
        width: axis(rng),
        height: axis(rng),
    }
}

fn to_taffy_space(space: Size<AvailableSpace>) -> taffy::Size<taffy::AvailableSpace> {
    let axis = |a| match a {
        AvailableSpace::Definite(v) => taffy::AvailableSpace::Definite(v),
        AvailableSpace::MinContent => taffy::AvailableSpace::MinContent,
        AvailableSpace::MaxContent => taffy::AvailableSpace::MaxContent,
    };
    taffy::Size {
        width: axis(space.width),
        height: axis(space.height),
    }
}

fn check_case(seed: u64) {
    let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let mut both = Both {
        ours: LayoutTree::new(),
        theirs: taffy::TaffyTree::new(),
        nodes: Vec::new(),
        paragraphs: Vec::new(),
    };
    both.theirs.enable_rounding();

    let roots: Vec<_> = (0..1 + rng.below(3))
        .map(|_| {
            let spec = random_spec(&mut rng, 0);
            both.build(&spec)
        })
        .collect();

    let mut our_state = vec![Paragraph::default(); both.paragraphs.len()];
    let mut their_state = our_state.clone();
    let mut our_calls: Vec<Call> = Vec::new();
    let mut their_calls: Vec<Call> = Vec::new();

    let first = random_space(&mut rng);
    let second = random_space(&mut rng);
    let mut runs = Vec::new();
    for &(root, troot) in &roots {
        runs.push((root, troot, first));
        if rng.chance(40) {
            runs.push((root, troot, second));
            runs.push((root, troot, first));
        }
    }

    for (step, &(root, troot, available)) in runs.iter().enumerate() {
        let paragraphs = &both.paragraphs;
        both.ours
            .compute_layout(root, available, &mut |known, avail, id| {
                our_calls.push((
                    id,
                    [known.width, known.height],
                    [space(avail.width), space(avail.height)],
                ));
                measure(
                    &paragraphs[id as usize],
                    &mut our_state[id as usize],
                    known,
                    avail,
                )
            });
        both.theirs
            .compute_layout_with_measure(
                troot,
                to_taffy_space(available),
                |known, avail, _, id, _| {
                    let Some(id) = id else {
                        return taffy::Size::ZERO;
                    };
                    let avail = Size {
                        width: match avail.width {
                            taffy::AvailableSpace::Definite(v) => AvailableSpace::Definite(v),
                            taffy::AvailableSpace::MinContent => AvailableSpace::MinContent,
                            taffy::AvailableSpace::MaxContent => AvailableSpace::MaxContent,
                        },
                        height: match avail.height {
                            taffy::AvailableSpace::Definite(v) => AvailableSpace::Definite(v),
                            taffy::AvailableSpace::MinContent => AvailableSpace::MinContent,
                            taffy::AvailableSpace::MaxContent => AvailableSpace::MaxContent,
                        },
                    };
                    let known = Size {
                        width: known.width,
                        height: known.height,
                    };
                    their_calls.push((
                        *id,
                        [known.width, known.height],
                        [space(avail.width), space(avail.height)],
                    ));
                    let size = measure(
                        &paragraphs[*id as usize],
                        &mut their_state[*id as usize],
                        known,
                        avail,
                    );
                    taffy::Size {
                        width: size.width,
                        height: size.height,
                    }
                },
            )
            .unwrap();

        assert_eq!(
            our_calls, their_calls,
            "seed {seed} run {step}: measure calls differ"
        );
        for (i, &(ours, theirs)) in both.nodes.iter().enumerate() {
            let a = both.ours.layout(ours);
            let b = both.theirs.layout(theirs).unwrap();
            let same = a.location.x == b.location.x
                && a.location.y == b.location.y
                && a.size.width == b.size.width
                && a.size.height == b.size.height;
            assert!(
                same,
                "seed {seed} run {step} node {i}: ours {a:?} vs taffy loc {:?} size {:?}",
                b.location, b.size
            );
        }
    }
}

#[test]
fn matches_taffy_on_random_trees() {
    let cases: u64 = std::env::var("LAYOUT_CASES")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(4000);
    for seed in 1..=cases {
        check_case(seed);
    }
}
