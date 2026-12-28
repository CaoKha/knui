//! Lines and blocks of terminal programs (U+2500 to U+259F). A font's own don't meet between rows, so
//! they are drawn, on whole pixels.

use rune::{Color, LineCap, Shape};

/// The up, right, down and left arm of U+2500 to U+257F: 0 is none, 1 light, 2 heavy and 3 double.
/// The font draws the dashed ones.
const ARMS: &[u8; 4 * 128] = b"\
    0101020210102020000000000000000000000000000000000110021001200220\
    0011001200210022110012002100220010011002200120021110121021101120\
    2120221012202220101110122011102120212012102220220111011202110212\
    0121012202210222110111021201120221012102220122021111111212111212\
    2111112121212112221111221221221212222122222122220000000000000000\
    0303303003100130033000130031003313003100330010033001300313103130\
    3330101330313033031301310333130331013303131331313333011000111001\
    1100000000000000000110000100001000022000020000200201102001022010";

/// A cell of the terminal, in points.
#[derive(Clone, Copy)]
pub struct Place {
    pub x: f32,
    pub width: f32,
    pub height: f32,
    /// Pixels in a point.
    pub scale: f32,
}

/// Adds the character to `shape`. Returns whether it did, or the font has to draw it.
pub fn draw(shape: Shape, character: char, place: Place, color: Color) -> (Shape, bool) {
    let shape = match character {
        '╭' | '╮' | '╯' | '╰' => place.corner(shape, character, color),
        '\u{2500}'..='\u{257F}' => {
            let index = 4 * (character as usize - 0x2500);
            let arms = [0, 1, 2, 3].map(|arm| ARMS[index + arm] - b'0');
            if arms == [0; 4] {
                return (shape, false);
            }
            place.lines(shape, arms, color)
        }
        '\u{2580}'..='\u{259F}' => place.block(shape, character, color),
        _ => return (shape, false),
    };
    (shape, true)
}

impl Place {
    /// The width of a light line in pixels.
    fn light(self) -> f32 {
        self.scale.round().max(1.0)
    }

    fn pixels(self) -> (f32, f32) {
        let pixels = |points: f32| (points * self.scale).round();
        (pixels(self.width), pixels(self.height))
    }

    /// From the left, top, right and bottom in pixels.
    fn rect(self, shape: Shape, [left, top, right, bottom]: [f32; 4], color: Color) -> Shape {
        let points = |pixels: f32| pixels / self.scale;
        let size = [points(right - left), points(bottom - top)];
        shape.rect(
            [self.x + points(left), points(top), size[0], size[1]],
            color,
        )
    }

    fn lines(self, mut shape: Shape, arms: [u8; 4], color: Color) -> Shape {
        let (width, height) = self.pixels();
        let light = self.light();
        // Where a light line starts, across.
        let middle = |length: f32| ((length - light) / 2.0).floor();
        for (arm, weight) in arms.into_iter().enumerate() {
            let sideways = arm % 2 == 1;
            let forwards = arm == 1 || arm == 2;
            let opposite = arms[(arm + 2) % 4];
            let (along, across, length) = if sideways {
                (middle(width), middle(height), width)
            } else {
                (middle(height), middle(width), height)
            };
            // The two arms that cross this one: at the smaller coordinate, then the larger.
            let sides = if sideways {
                [arms[0], arms[2]]
            } else {
                [arms[3], arms[1]]
            };
            // Each line starts across, is so thick, and goes so far past a light line in the middle.
            let lines = match weight {
                0 => continue,
                1 | 2 => {
                    let past = match (opposite, sides) {
                        (0, [3, 3]) => -light,
                        (0, [3, _] | [_, 3]) => light,
                        (0, [2, _] | [_, 2]) if forwards => (light / 2.0).ceil(),
                        (0, [2, _] | [_, 2]) => (light / 2.0).floor(),
                        _ => 0.0,
                    };
                    let extra = if weight == 2 { light } else { 0.0 };
                    [
                        Some(((across - extra / 2.0).floor(), light + extra, past)),
                        None,
                    ]
                }
                _ => [(-light, sides[0], sides[1]), (light, sides[1], sides[0])].map(
                    |(shift, side, other)| {
                        let past = match (side, opposite, other) {
                            // It ends at the side arm's nearer line,
                            (3, ..) => -light,
                            // or goes around the outside of a corner.
                            (0, 0, 3) => light,
                            _ => 0.0,
                        };
                        Some((across + shift, light, past))
                    },
                ),
            };
            for (start, thickness, past) in lines.into_iter().flatten() {
                let (from, to) = if forwards {
                    (along - past, length)
                } else {
                    (0.0, along + light + past)
                };
                let rect = if sideways {
                    [from, start, to, start + thickness]
                } else {
                    [start, from, start + thickness, to]
                };
                shape = self.rect(shape, rect, color);
            }
        }
        shape
    }

    fn corner(self, shape: Shape, character: char, color: Color) -> Shape {
        const STEPS: u8 = 8;
        let (width, height) = self.pixels();
        let light = self.light();
        let middle = |length: f32| ((length - light) / 2.0).floor() + light / 2.0;
        let (x, y) = (middle(width), middle(height));
        let radius = x.min(y);
        let right = matches!(character, '╭' | '╰');
        let down = matches!(character, '╭' | '╮');
        let sign = |positive: bool| if positive { 1.0 } else { -1.0 };
        let (dx, dy) = (sign(right), sign(down));
        // From the side of the cell, around a quarter of a circle, to its top or bottom.
        let mut points = vec![[if right { width } else { 0.0 }, y]];
        points.extend((0..=STEPS).map(|step| {
            let angle = f32::from(step) / f32::from(STEPS) * std::f32::consts::FRAC_PI_2;
            [
                x + dx * radius * (1.0 - angle.sin()),
                y + dy * radius * (1.0 - angle.cos()),
            ]
        }));
        points.push([x, if down { height } else { 0.0 }]);
        for point in &mut points {
            *point = [self.x + point[0] / self.scale, point[1] / self.scale];
        }
        shape.stroke_with(points, false, light / self.scale, LineCap::Butt, color)
    }

    fn block(self, shape: Shape, character: char, color: Color) -> Shape {
        let (width, height) = self.pixels();
        let part = |length: f32, eighths: u32| (length * eighths as f32 / 8.0).round();
        let code = character as u32;
        let rect = match code {
            0x2580 => [0.0, 0.0, width, part(height, 4)],
            0x2581..=0x2588 => [0.0, height - part(height, code - 0x2580), width, height],
            0x2589..=0x258F => [0.0, 0.0, part(width, 0x2590 - code), height],
            0x2590 => [part(width, 4), 0.0, width, height],
            0x2591..=0x2593 => {
                let shade = color.alpha((code - 0x2590) as f32 / 4.0);
                return self.rect(shape, [0.0, 0.0, width, height], shade);
            }
            0x2594 => [0.0, 0.0, width, part(height, 1)],
            0x2595 => [width - part(width, 1), 0.0, width, height],
            _ => return self.quarters(shape, code, color),
        };
        self.rect(shape, rect, color)
    }

    fn quarters(self, mut shape: Shape, code: u32, color: Color) -> Shape {
        /// Of U+2596 to U+259F: 1 is the upper left, 2 the upper right, 4 the lower left, 8 the lower right.
        const QUARTERS: [u8; 10] = [4, 8, 1, 13, 9, 7, 11, 2, 6, 14];
        let (width, height) = self.pixels();
        let (x, y) = ((width / 2.0).round(), (height / 2.0).round());
        let quarters = QUARTERS[(code - 0x2596) as usize];
        for (bit, rect) in [
            (1, [0.0, 0.0, x, y]),
            (2, [x, 0.0, width, y]),
            (4, [0.0, y, x, height]),
            (8, [x, y, width, height]),
        ] {
            if quarters & bit != 0 {
                shape = self.rect(shape, rect, color);
            }
        }
        shape
    }
}
