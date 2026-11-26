//! The revision graph: lanes laid out newest first, drawn one table row at a time as a small
//! SVG. The layout is the desktop explorer's (`desktop/gui/src/explorer.cpp`): each lane holds
//! the revision it is waiting to reach; a revision takes the first lane leading to it, and a
//! parent already waited for is joined rather than given a new lane.
//!
//! Colours are CSS classes (`b0`..`b5`, `bm` for revisions outside the listed branches), so
//! the palette stays in the stylesheet and the content security policy needs no inline style.

use maud::Markup;
use maud::html;

/// Lane spacing and row height, in pixels.
const LANE: u32 = 14;
const ROW: u32 = 20;
const LEFT: u32 = 10;
/// How many branch colours the stylesheet defines.
pub const COLOURS: usize = 6;

/// One revision as the graph sees it.
pub struct Node<'a> {
    pub id: &'a str,
    pub parents: Vec<&'a str>,
    /// Index of the revision's branch colour, or `None` for an unlisted branch.
    pub colour: Option<usize>,
}

/// The lanes around one revision.
#[derive(Debug, Default, PartialEq)]
pub struct Row<'a> {
    before: Vec<Option<&'a str>>,
    after: Vec<Option<&'a str>>,
    node: usize,
    incoming: Vec<usize>,
    /// For each parent: its lane and whether it is the first parent.
    parents: Vec<(usize, bool)>,
}

/// The rows for `nodes`, which must be newest first, and the widest lane count.
pub fn layout<'a>(nodes: &[Node<'a>]) -> (Vec<Row<'a>>, usize) {
    let mut lanes: Vec<Option<&str>> = Vec::new();
    let mut widest = 0;
    let mut rows = Vec::with_capacity(nodes.len());
    for node in nodes {
        let mut row = Row { before: lanes.clone(), ..Row::default() };
        row.incoming = lanes.iter().enumerate().filter(|(_, lane)| **lane == Some(node.id)).map(|(i, _)| i).collect();
        row.node = match row.incoming.first() {
            Some(&first) => first,
            None => free_lane(&mut lanes), // a branch head: nothing above leads here
        };
        for &i in &row.incoming {
            lanes[i] = None;
        }
        for (k, &parent) in node.parents.iter().enumerate() {
            let lane = match lanes.iter().position(|lane| *lane == Some(parent)) {
                Some(joined) => joined,
                None => {
                    let lane = if k == 0 && lanes[row.node].is_none() { row.node } else { free_lane(&mut lanes) };
                    lanes[lane] = Some(parent);
                    lane
                }
            };
            row.parents.push((lane, k == 0));
        }
        while lanes.last() == Some(&None) {
            lanes.pop();
        }
        row.after = lanes.clone();
        widest = widest.max(row.before.len()).max(row.after.len()).max(row.node + 1);
        rows.push(row);
    }
    (rows, widest)
}

fn free_lane(lanes: &mut Vec<Option<&str>>) -> usize {
    if let Some(free) = lanes.iter().position(Option::is_none) {
        return free;
    }
    lanes.push(None);
    lanes.len() - 1
}

/// The SVG for row `index`. `colour_of` gives the colour class of the revision a lane leads to.
pub fn draw(rows: &[Row], nodes: &[Node], index: usize, widest: usize, colour_of: &dyn Fn(&str) -> &'static str) -> Markup {
    let row = &rows[index];
    let node = &nodes[index];
    let width = LEFT + widest as u32 * LANE;
    let x = |lane: usize| LEFT + lane as u32 * LANE;
    let mid = ROW / 2;
    let own = class(node.colour);
    // Each line is a 2-pixel rectangle, as the desktop draws them.
    let vline = |lane: usize, y0: u32, y1: u32, c: &str| html! {
        rect class=(c) x=(x(lane) - 1) y=(y0) width="2" height=(y1 - y0) {}
    };
    let hline = |from: usize, to: usize, c: &str| {
        let (a, b) = (x(from.min(to)), x(from.max(to)));
        html! { rect class=(c) x=(a - 1) y=(mid - 1) width=(b - a + 2) height="2" {} }
    };
    html! {
        svg.graph width=(width) height=(ROW) viewBox=(format!("0 0 {width} {ROW}")) aria-hidden="true" {
            // Lanes passing straight through.
            @for (lane, waiting) in row.before.iter().enumerate() {
                @if let Some(waiting) = waiting {
                    @if *waiting != node.id && row.after.get(lane) == Some(&Some(*waiting)) {
                        (vline(lane, 0, ROW, colour_of(waiting)))
                    }
                }
            }
            // Into this revision from its children, then out to its parents.
            @for &lane in &row.incoming {
                (vline(lane, 0, mid, own))
                (hline(lane, row.node, own))
            }
            @for (k, &(lane, first)) in row.parents.iter().enumerate() {
                @let c = if first { own } else { colour_of(node.parents[k]) };
                (hline(row.node, lane, c))
                (vline(lane, mid, ROW, c))
            }
            rect.ink x=(x(row.node) - 5) y=(mid - 5) width="10" height="10" {}
            rect class=(own) x=(x(row.node) - 4) y=(mid - 4) width="8" height="8" {}
            @if node.parents.len() > 1 {
                // Merges are hollow.
                rect.ink x=(x(row.node) - 2) y=(mid - 2) width="4" height="4" {}
            }
        }
    }
}

/// The colour class for a branch colour index.
pub fn class(colour: Option<usize>) -> &'static str {
    const CLASSES: [&str; COLOURS] = ["b0", "b1", "b2", "b3", "b4", "b5"];
    colour.map_or("bm", |c| CLASSES[c % COLOURS])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node<'a>(id: &'a str, parents: &[&'a str]) -> Node<'a> {
        Node { id, parents: parents.to_vec(), colour: Some(0) }
    }

    #[test]
    fn a_line_stays_in_one_lane() {
        let nodes = [node("c", &["b"]), node("b", &["a"]), node("a", &[])];
        let (rows, widest) = layout(&nodes);
        assert_eq!(widest, 1);
        assert!(rows.iter().all(|row| row.node == 0));
        assert_eq!(rows[2].after, Vec::<Option<&str>>::new());
    }

    #[test]
    fn a_merge_opens_a_lane_and_a_shared_parent_joins_it() {
        // m merges f into main; f and b both come from a.
        let nodes = [node("m", &["b", "f"]), node("f", &["a"]), node("b", &["a"]), node("a", &[])];
        let (rows, widest) = layout(&nodes);
        assert_eq!(widest, 2);
        assert_eq!(rows[0].parents, vec![(0, true), (1, false)]);
        assert_eq!(rows[1].node, 1);
        // f's lane already waits for a, so b joins it instead of keeping its own.
        assert_eq!(rows[2].parents, vec![(1, true)]);
        assert_eq!(rows[2].after, vec![None, Some("a")]);
        assert_eq!(rows[3].incoming, vec![1]);
    }

    #[test]
    fn two_heads_get_two_lanes() {
        let nodes = [node("x", &["a"]), node("y", &["a"]), node("a", &[])];
        let (rows, _) = layout(&nodes);
        assert_eq!(rows[0].node, 0);
        assert_eq!(rows[1].node, 1);
        assert_eq!(rows[2].node, 0);
    }

    #[test]
    fn rows_draw_without_inline_style() {
        let nodes = [node("m", &["b", "f"]), node("f", &["a"]), node("b", &["a"]), node("a", &[])];
        let (rows, widest) = layout(&nodes);
        for i in 0..nodes.len() {
            let svg = draw(&rows, &nodes, i, widest, &|_| "b1").into_string();
            assert!(svg.starts_with("<svg"), "{svg}");
            assert!(!svg.contains("style="), "{svg}");
        }
    }
}
