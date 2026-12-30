//! Neutral 16 px line icons. Shape carries kind even in monochrome.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Icon {
    Function,
    Variable,
    Parameter,
    Keyword,
    Type,
    Snippet,
    File,
    Folder,
    Label,
    Bulb,
    Refactor,
    Error,
    Symbol,
}

pub(super) fn kind(kind: Option<u32>, label: &str) -> Icon {
    use Icon::*;
    match kind {
        Some(2..=4) => Function,
        Some(5 | 6 | 10) if label.trim_end().ends_with(':') => Parameter,
        Some(5 | 6 | 10 | 12 | 20 | 21) => Variable,
        Some(7 | 8 | 13 | 22 | 25) => Type,
        Some(14 | 24) => Keyword,
        Some(15) => Snippet,
        Some(17) => File,
        Some(9 | 19) => Folder,
        Some(18) => Label,
        _ => Symbol,
    }
}

pub(super) fn draw(icon: Icon, color: u32) -> impl IntoElement {
    gpui::canvas(
        |_, _, _| (),
        move |b, _, w, _| {
            let p = |x, y| point(b.left() + px(x), b.top() + px(y));
            let mut path = gpui::PathBuilder::stroke(px(1.5));
            use Icon::*;
            let strokes: &[&[(u8, u8)]] = match icon {
                Function => {
                    path.move_to(p(12., 3.));
                    path.curve_to(p(8., 7.), p(9., 1.));
                    path.curve_to(p(4., 13.), p(7., 15.));
                    &[&[(4, 7), (12, 7)]]
                }
                Variable => &[&[(3, 4), (7, 12), (9, 12), (13, 4)]],
                Parameter => &[
                    &[(5, 2), (3, 6), (3, 10), (5, 14)],
                    &[(11, 2), (13, 6), (13, 10), (11, 14)],
                    &[(7, 8), (9, 8)],
                ],
                Keyword => &[&[(6, 4), (2, 8), (6, 12)], &[(10, 4), (14, 8), (10, 12)]],
                Type => &[
                    &[
                        (2, 5),
                        (8, 2),
                        (14, 5),
                        (14, 11),
                        (8, 14),
                        (2, 11),
                        (2, 5),
                        (8, 8),
                        (14, 5),
                    ],
                    &[(8, 8), (8, 14)],
                ],
                File => &[
                    &[(3, 2), (9, 2), (13, 6), (13, 14), (3, 14), (3, 2)],
                    &[(9, 2), (9, 6), (13, 6)],
                ],
                Folder => &[&[(2, 3), (6, 3), (8, 5), (14, 5), (14, 13), (2, 13), (2, 3)]],
                Label => &[&[(3, 2), (13, 2), (13, 14), (8, 10), (3, 14), (3, 2)]],
                Snippet => &[
                    &[(2, 2), (10, 2), (14, 6), (14, 14), (2, 14), (2, 2)],
                    &[(7, 6), (5, 6), (5, 11), (7, 11)],
                    &[(9, 6), (11, 6), (11, 11), (9, 11)],
                ],
                Bulb => {
                    path.move_to(p(6., 11.));
                    path.curve_to(p(3.5, 6.), p(3.5, 8.));
                    path.cubic_bezier_to(p(12.5, 6.), p(3.5, 0.), p(12.5, 0.));
                    path.curve_to(p(10., 11.), p(12.5, 8.));
                    &[&[(5, 11), (11, 11)], &[(6, 14), (10, 14)]]
                }
                Refactor => &[&[(2, 5), (13, 5), (10, 2)], &[(14, 11), (3, 11), (6, 14)]],
                Error => &[
                    &[
                        (5, 2),
                        (11, 2),
                        (14, 5),
                        (14, 11),
                        (11, 14),
                        (5, 14),
                        (2, 11),
                        (2, 5),
                        (5, 2),
                    ],
                    &[(8, 4), (8, 9)],
                    &[(8, 10), (8, 12)],
                ],
                Symbol => &[&[(8, 2), (14, 8), (8, 14), (2, 8), (8, 2)]],
            };
            for stroke in strokes {
                for (i, &(x, y)) in stroke.iter().enumerate() {
                    let q = p(x.into(), y.into());
                    if i == 0 {
                        path.move_to(q);
                    } else {
                        path.line_to(q);
                    }
                }
            }
            if let Ok(path) = path.build() {
                w.paint_path(path, rgb(color));
            }
        },
    )
    .size(px(16.))
    .flex_shrink_0()
}
