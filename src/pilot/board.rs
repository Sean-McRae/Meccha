//! Things laid out in a grid (a board, a seat plan, a keypad, a wall of
//! tiles) read as rows and columns, with the empty places in them: where
//! something is says as much there as what it is, and one line of text per
//! cell loses it.
//!
//! Only the shape on screen counts, not the markup: cells are boxes of one
//! size standing in even rows and columns, however the page places them.

use crate::browser::dom::snapshot::DomRect;

/// Longest text a cell may hold; longer is prose, read as lines.
const CELL_CAP: usize = 24;
/// Most rows or columns.
const SIDE: usize = 40;
/// Smallest cell worth the name, in CSS pixels.
const MIN_CELL: f64 = 8.0;

fn centre(r: &DomRect) -> (f64, f64) {
    (r.x + r.width / 2.0, r.y + r.height / 2.0)
}

/// Distinct positions along one axis, those closer than `near` being one.
fn lanes(mut at: Vec<f64>, near: f64) -> Vec<f64> {
    at.sort_by(f64::total_cmp);
    let mut out: Vec<f64> = Vec::new();
    for x in at {
        if out.last().is_none_or(|l| x - l > near) {
            out.push(x);
        }
    }
    out
}

/// The lane `x` stands in, if it stands in one.
fn lane(lanes: &[f64], x: f64, near: f64) -> Option<usize> {
    lanes.iter().position(|l| (l - x).abs() <= near)
}

/// The grid `texts` stand in, one row per line, or `None` when they do not
/// stand in one. `boxes` are the visible elements around them; `texts` come
/// in paint order, and of two on top of each other the last is seen.
pub fn read(boxes: &[DomRect], texts: &[(DomRect, String)]) -> Option<String> {
    if texts.is_empty() || texts.iter().any(|(_, t)| t.chars().count() > CELL_CAP || t.contains('\n')) {
        return None;
    }
    let boxes: Vec<DomRect> = boxes.iter().filter(|b| b.width >= MIN_CELL && b.height >= MIN_CELL).copied().collect();
    let mut tried: Vec<(f64, f64)> = Vec::new();
    let mut best: Option<(usize, String)> = None;
    for b in &boxes {
        let like = |w: f64, h: f64| (b.width - w).abs() <= w * 0.08 && (b.height - h).abs() <= h * 0.08;
        if tried.iter().any(|&(w, h)| like(w, h)) {
            continue;
        }
        if tried.len() == 12 {
            break;
        }
        tried.push((b.width, b.height));
        if let Some((n, text)) = of_size(&boxes, texts, b.width, b.height) {
            if best.as_ref().is_none_or(|(m, _)| n > *m) {
                best = Some((n, text));
            }
        }
    }
    best.map(|(_, t)| t)
}

/// The grid whose cells measure `w` by `h`, and how many it has.
fn of_size(boxes: &[DomRect], texts: &[(DomRect, String)], w: f64, h: f64) -> Option<(usize, String)> {
    let cells: Vec<&DomRect> = boxes.iter().filter(|b| (b.width - w).abs() <= w * 0.08 && (b.height - h).abs() <= h * 0.08).collect();
    if cells.len() < 4 {
        return None;
    }
    let (near_x, near_y) = (w * 0.3, h * 0.3);
    let cols = lanes(cells.iter().map(|c| centre(c).0).collect(), near_x);
    let rows = lanes(cells.iter().map(|c| centre(c).1).collect(), near_y);
    if !(2..=SIDE).contains(&cols.len()) || !(2..=SIDE).contains(&rows.len()) {
        return None;
    }
    // Side by side, not merely of one size somewhere on the page.
    let tight = |l: &[f64], size: f64| l.windows(2).all(|p| p[1] - p[0] >= size * 0.9 && p[1] - p[0] <= size * 1.6);
    if !tight(&cols, w) || !tight(&rows, h) {
        return None;
    }
    let mut held = vec![false; cols.len() * rows.len()];
    for c in &cells {
        let (x, y) = centre(c);
        let (col, row) = (lane(&cols, x, near_x)?, lane(&rows, y, near_y)?);
        held[row * cols.len() + col] = true;
    }
    let count = held.iter().filter(|h| **h).count();
    if count * 10 < held.len() * 6 {
        return None;
    }
    // Every text stands in a cell, or this is not the grid they are in.
    let mut said: Vec<Vec<&(DomRect, String)>> = vec![Vec::new(); held.len()];
    for text in texts {
        let (x, y) = centre(&text.0);
        let inside = |c: &DomRect| x >= c.x && x <= c.x + c.width && y >= c.y && y <= c.y + c.height;
        let (x, y) = centre(cells.iter().find(|c| inside(c))?);
        let here = &mut said[lane(&rows, y, near_y)? * cols.len() + lane(&cols, x, near_x)?];
        here.retain(|had| !over(&had.0, &text.0));
        here.push(text);
    }
    let line = |r: usize| {
        (0..cols.len())
            .map(|c| match (&said[r * cols.len() + c][..], held[r * cols.len() + c]) {
                ([], true) => "·".into(),
                ([], false) => " ".into(),
                (here, _) => here.iter().map(|(_, t)| t.as_str()).collect::<Vec<_>>().join(" "),
            })
            .collect::<Vec<_>>()
            .join(" | ")
    };
    let body = (0..rows.len()).map(line).collect::<Vec<_>>().join("\n");
    Some((count, format!("grid of {} rows, {} columns (· is empty):\n{body}", rows.len(), cols.len())))
}

/// Whether one lies on top of the other, rather than beside it (a name
/// over a number).
fn over(a: &DomRect, b: &DomRect) -> bool {
    let w = (a.x + a.width).min(b.x + b.width) - a.x.max(b.x);
    let h = (a.y + a.height).min(b.y + b.height) - a.y.max(b.y);
    w > 1.0 && h > 1.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(col: usize, row: usize) -> DomRect {
        DomRect::new(100.0 + col as f64 * 60.0, 200.0 + row as f64 * 60.0, 52.0, 52.0)
    }

    fn text(cell: DomRect, t: &str) -> (DomRect, String) {
        (DomRect::new(cell.x + 20.0, cell.y + 18.0, 12.0, 16.0), t.into())
    }

    #[test]
    fn a_grid_reads_as_rows_with_its_empty_places() {
        let boxes: Vec<DomRect> = (0..9).map(|i| at(i % 3, i / 3)).collect();
        let texts = [text(at(2, 0), "X"), text(at(0, 2), "O")];
        assert_eq!(read(&boxes, &texts).as_deref(), Some("grid of 3 rows, 3 columns (· is empty):\n· | · | X\n· | · | ·\nO | · | ·"));
        // Pieces placed over the empty cells by hand, in any order.
        let mut placed = boxes.clone();
        placed.extend([at(0, 2), at(2, 0)]);
        assert_eq!(read(&placed, &texts), read(&boxes, &texts));
    }

    #[test]
    fn what_lies_on_top_is_what_is_read() {
        let mut boxes: Vec<DomRect> = (0..4).map(|i| at(i % 2, i / 2)).collect();
        boxes.extend([at(1, 1), at(1, 1)]);
        assert_eq!(read(&boxes, &[text(at(1, 1), "2"), text(at(1, 1), "4")]).as_deref(), Some("grid of 2 rows, 2 columns (· is empty):\n· | ·\n· | 4"));
        // Two texts beside each other in one cell are both read.
        let c = at(0, 0);
        let two = [(DomRect::new(c.x, c.y, 40.0, 16.0), "Ada".to_string()), (DomRect::new(c.x, c.y + 20.0, 20.0, 16.0), "12".to_string())];
        assert_eq!(read(&boxes[..4], &two).as_deref(), Some("grid of 2 rows, 2 columns (· is empty):\nAda 12 | ·\n· | ·"));
    }

    #[test]
    fn other_layouts_are_left_alone() {
        let cells: Vec<DomRect> = (0..4).map(|i| at(i % 2, i / 2)).collect();
        // A text outside the cells; prose; a list; boxes far apart.
        assert_eq!(read(&cells, &[text(at(0, 0), "a"), text(at(7, 7), "b")]), None);
        assert_eq!(read(&cells, &[text(at(0, 0), "a sentence that is far too long")]), None);
        let list: Vec<DomRect> = (0..5).map(|i| at(0, i)).collect();
        assert_eq!(read(&list, &[text(at(0, 1), "a")]), None);
        let far: Vec<DomRect> = (0..4).map(|i| at((i % 2) * 5, (i / 2) * 5)).collect();
        assert_eq!(read(&far, &[text(at(0, 0), "a")]), None);
        assert_eq!(read(&[], &[]), None);
    }
}
