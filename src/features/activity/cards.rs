//! Draws the `/stats` pictures: an SVG first, then a PNG.
//!
//! Discord shows these about 550 pixels wide on a computer and 280 on a phone, so
//! they are drawn 1100 wide with nothing smaller than 30 pixels of text.

use std::fmt::Write;
use std::sync::{Arc, LazyLock};

use chrono::{Datelike, Days, NaiveDate};
use resvg::{tiny_skia, usvg};

const WIDTH: f32 = 1100.0;
const PAD: f32 = 44.0;
const RIGHT: f32 = WIDTH - PAD;

const SURFACE: &str = "#1c1d22";
const EMPTY: &str = "#2b2d34";
const HIGHLIGHT: &str = "#33353d";
const OTHER: &str = "#5b5e69";
const INK: &str = "#f2f3f5";
const MUTED: &str = "#a9acb6";
/// Behind the initial of someone whose picture can't be shown.
const FACES: [&str; 6] = [
    "#7b6fd0", "#b0643c", "#4a7f8c", "#9c4f78", "#6b7f3e", "#8a6a3a",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Color {
    Blue,
    Green,
}

impl Color {
    fn solid(self) -> &'static str {
        self.shades()[1]
    }

    /// From a little to a lot.
    fn shades(self) -> [&'static str; 4] {
        match self {
            Color::Blue => ["#1757ac", "#338ced", "#84b9f3", "#cce3fd"],
            Color::Green => ["#00614f", "#00a888", "#62d3ba", "#c3f3e7"],
        }
    }
}

/// A member or a server.
#[derive(Clone, Default)]
pub struct Face {
    pub name: String,
    /// PNG, WebP or JPEG. Their initial is drawn if there is none.
    pub picture: Option<Arc<Vec<u8>>>,
}

pub struct Header {
    pub face: Face,
    pub title: String,
    pub subtitle: String,
}

pub struct Bar {
    pub name: String,
    pub value: f64,
    pub label: String,
    /// Several small things added together.
    pub is_rest: bool,
}

/// A finished drawing.
pub struct Card {
    svg: String,
    pictures: Vec<Arc<Vec<u8>>>,
    /// What the picture says, for screen readers.
    pub alt: String,
}

static FONTS: LazyLock<usvg::FontdbResolver> = LazyLock::new(usvg::FontdbResolver::system);

impl Card {
    /// Takes about 20 ms, so call it off the async threads. The first call also
    /// looks up the installed fonts.
    pub fn to_png(&self) -> anyhow::Result<Vec<u8>> {
        let resolvers = usvg::Resolvers {
            image_href: usvg::ImageHrefResolver {
                resolve_data: Box::new(|_, _, _, _| None),
                resolve_string: Box::new(|index, _, _| {
                    image_kind(self.pictures.get(index.parse::<usize>().ok()?)?)
                }),
            },
            font: &*FONTS,
        };
        let tree = usvg::Tree::from_str(&self.svg, &usvg::Options::default(), &resolvers)?;
        let size = tree.size().to_int_size();
        let mut pixels = tiny_skia::Pixmap::new(size.width(), size.height())
            .ok_or_else(|| anyhow::anyhow!("the picture has no size"))?;
        resvg::render(
            &tree,
            tiny_skia::Transform::identity(),
            &mut pixels.as_mut(),
        );
        Ok(pixels.encode_png()?)
    }
}

fn image_kind(data: &Arc<Vec<u8>>) -> Option<usvg::ImageKind> {
    match data.as_slice() {
        [0x89, b'P', b'N', b'G', ..] => Some(usvg::ImageKind::PNG(data.clone())),
        [0xff, 0xd8, 0xff, ..] => Some(usvg::ImageKind::JPEG(data.clone())),
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => Some(usvg::ImageKind::WEBP(data.clone())),
        _ => None,
    }
}

/// The last year as two rows of about six months, which keeps the squares big enough
/// to see on a phone. Days before `tracked_from` are only outlined.
pub fn year(
    header: &Header,
    note: &str,
    color: Color,
    end: NaiveDate,
    tracked_from: NaiveDate,
    value: impl Fn(NaiveDate) -> f64,
) -> Card {
    const WEEKS: u64 = 53;
    const TOP_WEEKS: u64 = 26;
    const PITCH: f32 = 35.0;
    const SIDE: f32 = 30.0;

    let mut canvas = Canvas::new(header);
    let first = first_day_of_year(end);
    let cuts = quarters(first.iter_days().take_while(|d| *d <= end).map(&value));
    let last_sunday = end - Days::new(end.weekday().num_days_from_sunday().into());
    let left = RIGHT - (WEEKS - TOP_WEEKS) as f32 * PITCH + (PITCH - SIDE);
    let tops = [186.0, 186.0 + 7.0 * PITCH + 54.0];

    for top in tops {
        for (row, name) in [(1.0, "Mon"), (3.0, "Wed"), (5.0, "Fri")] {
            let y = top + row * PITCH + 26.0;
            canvas.text((PAD - 8.0, y), name, Style::muted(30.0));
        }
    }
    for week in 0..WEEKS {
        let (top, column) = if week < TOP_WEEKS {
            (tops[0], week)
        } else {
            (tops[1], week - TOP_WEEKS)
        };
        let x = left + column as f32 * PITCH;
        let sunday = last_sunday - Days::new(7 * (WEEKS - 1 - week));
        for (row, day) in sunday.iter_days().take(7).enumerate() {
            if day < first || day > end {
                continue;
            }
            // A name in the last column would run off the edge.
            if day.day() == 1 && week + 1 < WEEKS {
                let month = day.format("%b").to_string();
                canvas.text((x, top - 14.0), &month, Style::muted(32.0));
            }
            let y = top + row as f32 * PITCH;
            if day < tracked_from {
                canvas.outline(x, y, SIDE);
            } else {
                let fill = shade(value(day), cuts, color);
                canvas.rect((x, y), (SIDE, SIDE), 6.0, fill);
            }
        }
    }
    let y = tops[1] + 7.0 * PITCH + 44.0;
    canvas.text((PAD, y), note, Style::muted(32.0));
    canvas.legend(y, color);
    canvas.finish(header, note, y + 36.0)
}

/// The first day that `year` shows.
pub fn first_day_of_year(end: NaiveDate) -> NaiveDate {
    end - Days::new(364)
}

/// Activity by weekday and hour, as `grid[days from Monday][hour]`.
pub fn hours(header: &Header, color: Color, grid: &[[f64; 24]; 7]) -> Card {
    const ROW: f32 = 54.0;
    const GAP: f32 = 5.0;
    let (left, top) = (PAD + 76.0, 172.0);
    let column = (RIGHT - left) / 24.0;

    let mut canvas = Canvas::new(header);
    let cuts = shares_of_highest(grid.iter().flatten().copied());
    let days = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
    for (row, (name, values)) in days.iter().zip(grid).enumerate() {
        let y = top + row as f32 * ROW;
        canvas.text((PAD, y + 36.0), name, Style::muted(32.0));
        for (hour, value) in values.iter().enumerate() {
            let x = left + hour as f32 * column;
            let size = (column - GAP, ROW - GAP);
            canvas.rect((x, y), size, 7.0, shade(*value, cuts, color));
        }
    }
    let y = top + 7.0 * ROW + 38.0;
    for (hour, name) in [
        (0.0, "midnight"),
        (6.0, "6 am"),
        (12.0, "noon"),
        (18.0, "6 pm"),
    ] {
        canvas.text((left + hour * column, y), name, Style::muted(32.0));
    }
    canvas.legend(y + 54.0, color);
    canvas.finish(header, "", y + 90.0)
}

/// One bar per thing, in the order given.
pub fn bars(header: &Header, color: Color, bars: &[Bar]) -> Card {
    let mut canvas = Canvas::new(header);
    let column = Column {
        name_x: PAD,
        bar_x: PAD + 330.0,
    };
    for (i, bar) in bars.iter().enumerate() {
        canvas.bar_row(i, &column, bar, highest(bars), color);
    }
    let alt = describe(bars);
    canvas.finish(header, &alt, row_top(bars.len()) + 28.0)
}

/// Like `bars`, with positions and faces. `own` is the row to highlight.
pub fn ranking(
    header: &Header,
    color: Color,
    bars: &[Bar],
    faces: &[Face],
    own: Option<usize>,
) -> Card {
    let mut canvas = Canvas::new(header);
    let column = Column {
        name_x: PAD + 122.0,
        bar_x: PAD + 390.0,
    };
    for (i, (bar, face)) in bars.iter().zip(faces).enumerate() {
        let top = row_top(i);
        let middle = top + ROW_HEIGHT / 2.0;
        if own == Some(i) {
            let size = (WIDTH - 2.0 * PAD + 40.0, ROW_HEIGHT - 4.0);
            canvas.rect((PAD - 20.0, top + 2.0), size, 12.0, HIGHLIGHT);
        }
        let position = (i + 1).to_string();
        let style = Style::muted(32.0).bold().anchor("end");
        canvas.text((PAD + 36.0, middle + 11.0), &position, style);
        canvas.face((PAD + 82.0, middle), 24.0, face);
        canvas.bar_row(i, &column, bar, highest(bars), color);
    }
    let alt = describe(bars);
    canvas.finish(header, &alt, row_top(bars.len()) + 28.0)
}

const ROW_HEIGHT: f32 = 66.0;

fn row_top(row: usize) -> f32 {
    164.0 + row as f32 * ROW_HEIGHT
}

struct Column {
    name_x: f32,
    bar_x: f32,
}

fn highest(bars: &[Bar]) -> f64 {
    bars.iter().map(|b| b.value).fold(0.0, f64::max)
}

fn describe(bars: &[Bar]) -> String {
    let rows: Vec<String> = bars
        .iter()
        .map(|b| format!("{} {}", b.name, b.label))
        .collect();
    rows.join(", ")
}

/// Limits that split the days with activity into four equal groups, so one very busy
/// day doesn't make all the others look empty.
fn quarters(values: impl Iterator<Item = f64>) -> [f64; 3] {
    let mut active: Vec<f64> = values.filter(|v| *v > 0.0).collect();
    active.sort_by(f64::total_cmp);
    // The highest value of each group but the last.
    [1, 2, 3].map(|q| match (active.len() * q).div_ceil(4) {
        0 => 0.0,
        size => active[size - 1],
    })
}

/// Limits as shares of the busiest value. Totals over many weeks are all fairly high,
/// so equal groups would paint a whole evening in the brightest shade.
fn shares_of_highest(values: impl Iterator<Item = f64>) -> [f64; 3] {
    let highest = values.fold(0.0, f64::max);
    [0.2, 0.45, 0.7].map(|share| share * highest)
}

fn shade(value: f64, cuts: [f64; 3], color: Color) -> &'static str {
    if value <= 0.0 {
        return EMPTY;
    }
    color.shades()[cuts.iter().filter(|cut| value > **cut).count()]
}

#[derive(Clone, Copy)]
struct Style {
    size: f32,
    weight: u16,
    fill: &'static str,
    anchor: &'static str,
}

impl Style {
    fn new(size: f32, weight: u16, fill: &'static str) -> Self {
        Style {
            size,
            weight,
            fill,
            anchor: "start",
        }
    }

    fn muted(size: f32) -> Self {
        Self::new(size, 400, MUTED)
    }

    fn bold(self) -> Self {
        Style {
            weight: 600,
            ..self
        }
    }

    fn anchor(self, anchor: &'static str) -> Self {
        Style { anchor, ..self }
    }
}

/// Collects SVG elements, starting with the header that every card has.
struct Canvas {
    svg: String,
    pictures: Vec<Arc<Vec<u8>>>,
}

impl Canvas {
    fn new(header: &Header) -> Self {
        let mut canvas = Canvas {
            svg: String::new(),
            pictures: Vec::new(),
        };
        canvas.face((PAD + 42.0, 82.0), 42.0, &header.face);
        let x = PAD + 106.0;
        let title = Style::new(48.0, 700, INK);
        canvas.fitted((x, 74.0), &header.title, title, RIGHT - x);
        canvas.fitted((x, 121.0), &header.subtitle, Style::muted(34.0), RIGHT - x);
        canvas
    }

    fn add(&mut self, element: std::fmt::Arguments<'_>) {
        self.svg
            .write_fmt(element)
            .expect("writing to a string never fails");
    }

    fn text(&mut self, (x, y): (f32, f32), text: &str, style: Style) {
        let Style {
            size,
            weight,
            fill,
            anchor,
        } = style;
        let text = escape(text);
        self.add(format_args!(
            r#"<text x="{x}" y="{y}" font-size="{size}" font-weight="{weight}" fill="{fill}" text-anchor="{anchor}">{text}</text>"#
        ));
    }

    /// Text shortened to about `width`.
    fn fitted(&mut self, at: (f32, f32), text: &str, style: Style, width: f32) {
        self.text(at, &shorten(text, width / style.size), style);
    }

    fn rect(&mut self, (x, y): (f32, f32), (w, h): (f32, f32), radius: f32, fill: &str) {
        self.add(format_args!(
            r#"<rect x="{x}" y="{y}" width="{w}" height="{h}" rx="{radius}" fill="{fill}"/>"#
        ));
    }

    fn outline(&mut self, x: f32, y: f32, side: f32) {
        let (x, y, side) = (x + 1.0, y + 1.0, side - 2.0);
        self.add(format_args!(
            r#"<rect x="{x}" y="{y}" width="{side}" height="{side}" rx="5" fill="none" stroke="{EMPTY}" stroke-width="2"/>"#
        ));
    }

    fn face(&mut self, (cx, cy): (f32, f32), radius: f32, face: &Face) {
        if let Some(picture) = &face.picture {
            let index = self.pictures.len();
            self.pictures.push(picture.clone());
            let (x, y, side) = (cx - radius, cy - radius, radius * 2.0);
            self.add(format_args!(
                r#"<clipPath id="face{index}"><circle cx="{cx}" cy="{cy}" r="{radius}"/></clipPath><image x="{x}" y="{y}" width="{side}" height="{side}" preserveAspectRatio="xMidYMid slice" clip-path="url(#face{index})" href="{index}"/>"#
            ));
            return;
        }
        let color = FACES[face.name.bytes().map(usize::from).sum::<usize>() % FACES.len()];
        self.add(format_args!(
            r#"<circle cx="{cx}" cy="{cy}" r="{radius}" fill="{color}"/>"#
        ));
        let initial: String = face
            .name
            .chars()
            .take(1)
            .flat_map(char::to_uppercase)
            .collect();
        let style = Style::new(radius, 600, "#ffffff").anchor("middle");
        self.text((cx, cy + radius * 0.36), &initial, style);
    }

    fn bar_row(&mut self, row: usize, column: &Column, bar: &Bar, highest: f64, color: Color) {
        const THICK: f32 = 28.0;
        const LABEL_ROOM: f32 = 130.0;
        let middle = row_top(row) + ROW_HEIGHT / 2.0;
        let (ink, fill) = if bar.is_rest {
            (MUTED, OTHER)
        } else {
            (INK, color.solid())
        };
        let name_width = column.bar_x - column.name_x - 16.0;
        let style = Style::new(32.0, 500, ink);
        self.fitted((column.name_x, middle + 11.0), &bar.name, style, name_width);

        let share = if highest > 0.0 {
            bar.value / highest
        } else {
            0.0
        };
        let width = (share as f32 * (RIGHT - column.bar_x - LABEL_ROOM)).max(6.0);
        // Square where it starts and round where it ends.
        let r = width.min(8.0);
        let (x, y, flat, side) = (
            column.bar_x,
            middle - THICK / 2.0,
            width - r,
            THICK - 2.0 * r,
        );
        self.add(format_args!(
            r#"<path d="M{x} {y}h{flat}a{r} {r} 0 0 1 {r} {r}v{side}a{r} {r} 0 0 1 -{r} {r}h-{flat}z" fill="{fill}"/>"#
        ));
        let label = Style::new(32.0, 600, INK);
        self.text((x + width + 14.0, middle + 11.0), &bar.label, label);
    }

    /// The shades from "less" to "more", ending at the right edge.
    fn legend(&mut self, y: f32, color: Color) {
        const PITCH: f32 = 34.0;
        let style = Style::muted(32.0).anchor("end");
        self.text((RIGHT, y), "more", style);
        let left = RIGHT - 88.0 - 5.0 * PITCH;
        self.text((left - 8.0, y), "less", style);
        for (i, fill) in std::iter::once(EMPTY).chain(color.shades()).enumerate() {
            let x = left + 2.0 + i as f32 * PITCH;
            self.rect((x, y - 23.0), (28.0, 28.0), 6.0, fill);
        }
    }

    fn finish(self, header: &Header, detail: &str, height: f32) -> Card {
        let alt = [&header.title, &header.subtitle, detail]
            .into_iter()
            .filter(|part| !part.is_empty())
            .map(|part| format!("{part}."))
            .collect::<Vec<_>>()
            .join(" ");
        Card {
            svg: format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="{WIDTH}" height="{height}" font-family="Inter, sans-serif"><rect width="{WIDTH}" height="{height}" fill="{SURFACE}"/>{}</svg>"#,
                self.svg
            ),
            pictures: self.pictures,
            alt,
        }
    }
}

/// Cut text to about `ems` times its font size.
fn shorten(text: &str, ems: f32) -> String {
    let width = |c: char| match c {
        ' ' | '.' | ',' | '\'' | '-' | '(' | ')' | 'f' | 'i' | 'j' | 'l' | 'r' | 't' => 0.35,
        'm' | 'w' | 'A'..='Z' => 0.8,
        ' '..='~' => 0.6,
        // Emoji, and Chinese, Japanese and Korean.
        _ => 1.0,
    };
    if text.chars().map(width).sum::<f32>() <= ems {
        return text.to_string();
    }
    let mut used = 1.0;
    let mut short: String = text
        .chars()
        .take_while(|c| {
            used += width(*c);
            used <= ems
        })
        .collect();
    short.truncate(short.trim_end().len());
    short.push('…');
    short
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            // Not allowed in XML at all.
            c if c.is_control() => {}
            '\u{fffe}' | '\u{ffff}' => {}
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(name: &str) -> Header {
        Header {
            face: Face {
                name: name.into(),
                picture: None,
            },
            title: "Title".into(),
            subtitle: "sub".into(),
        }
    }

    fn bar(name: &str, value: f64) -> Bar {
        Bar {
            name: name.into(),
            value,
            label: value.to_string(),
            is_rest: false,
        }
    }

    fn day(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    #[test]
    fn year_shows_every_day_once_whatever_weekday_it_ends_on() {
        for end in day(2026, 12, 20).iter_days().take(7) {
            let card = year(&header("a"), "", Color::Blue, end, end, |_| 0.0);
            // 364 days before tracking started, then one tracked day.
            assert_eq!(card.svg.matches("stroke-width").count(), 364, "{end}");
            assert_eq!(card.svg.matches(r#"width="30" height="30""#).count(), 1);
        }
    }

    #[test]
    fn a_busy_day_does_not_hide_the_others() {
        let cuts = quarters([0.0, 1.0, 2.0, 3.0, 900.0].into_iter());
        assert_eq!(shade(0.0, cuts, Color::Blue), EMPTY);
        assert_ne!(shade(1.0, cuts, Color::Blue), shade(3.0, cuts, Color::Blue));
        assert_eq!(shade(900.0, cuts, Color::Blue), Color::Blue.shades()[3]);
    }

    #[test]
    fn shortens_long_names() {
        assert_eq!(shorten("general", 10.0), "general");
        assert_eq!(shorten("a very long channel name", 6.0), "a very lon…");
        assert_eq!(shorten("日本語日本語", 4.0), "日本語…");
    }

    #[test]
    fn odd_names_and_pictures_still_draw() {
        let names = ["<b>&\"", "a\u{0}\u{b}b", "", "🐸 フロッグ", "\u{ffff}"];
        for name in names {
            let faces = [Face {
                name: name.into(),
                picture: Some(Arc::new(b"not a picture".to_vec())),
            }];
            let bars = [bar(name, 0.0)];
            let card = ranking(&header(name), Color::Green, &bars, &faces, Some(0));
            assert!(card.to_png().unwrap().starts_with(b"\x89PNG"), "{name:?}");
        }
    }

    #[test]
    fn describes_itself() {
        let card = bars(&header("a"), Color::Blue, &[bar("#general", 3.0)]);
        assert_eq!(card.alt, "Title. sub. #general 3.");
    }
}
