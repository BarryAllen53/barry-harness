use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::PathBuf;

use lopdf::{Dictionary, Document, Object, ObjectId, Stream, dictionary};
use skrifa::{
    FontRef, GlyphId, MetadataProvider as _,
    charmap::Charmap,
    instance::{LocationRef, Size},
    metrics::{GlyphMetrics, Metrics},
};
use subsetter::GlyphRemapper;

use super::{
    ToolError, failed, invalid,
    office::{Block, Style, runs},
};

const WIDTH: f32 = 595.0;
const HEIGHT: f32 = 842.0;
const MARGIN: f32 = 60.0;
const BODY: f32 = 10.5;
const LEADING: f32 = 1.42;
const FACES: [&[&str]; 6] = [
    &[
        "arial.ttf",
        "Arial.ttf",
        "DejaVuSans.ttf",
        "LiberationSans-Regular.ttf",
    ],
    &[
        "arialbd.ttf",
        "Arial Bold.ttf",
        "DejaVuSans-Bold.ttf",
        "LiberationSans-Bold.ttf",
    ],
    &[
        "ariali.ttf",
        "Arial Italic.ttf",
        "DejaVuSans-Oblique.ttf",
        "LiberationSans-Italic.ttf",
    ],
    &[
        "arialbi.ttf",
        "Arial Bold Italic.ttf",
        "DejaVuSans-BoldOblique.ttf",
        "LiberationSans-BoldItalic.ttf",
    ],
    &[
        "consola.ttf",
        "Courier New.ttf",
        "DejaVuSansMono.ttf",
        "LiberationMono-Regular.ttf",
    ],
    &["seguisym.ttf", "Arial Unicode.ttf", "DejaVuSans.ttf"],
];

type Line = Vec<(usize, String)>;

fn font_file(names: &[&str]) -> Option<Vec<u8>> {
    let mut folders: Vec<PathBuf> = [
        "/usr/share/fonts/truetype/dejavu",
        "/usr/share/fonts/truetype/liberation",
        "/usr/share/fonts/TTF",
        "/System/Library/Fonts/Supplemental",
    ]
    .iter()
    .map(PathBuf::from)
    .collect();
    if let Some(windows) = std::env::var_os("SystemRoot") {
        folders.insert(0, PathBuf::from(windows).join("Fonts"));
    }
    names
        .iter()
        .flat_map(|name| folders.iter().map(move |folder| folder.join(name)))
        .find_map(|path| std::fs::read(path).ok())
}

struct Face<'a> {
    letters: Charmap<'a>,
    widths: GlyphMetrics<'a>,
    about: Metrics,
}

impl<'a> Face<'a> {
    fn open(data: &'a [u8]) -> Option<Self> {
        let font = FontRef::from_index(data, 0).ok()?;
        let place = LocationRef::default();
        let about = font.metrics(Size::unscaled(), place);
        (about.units_per_em > 0).then(|| Self {
            letters: font.charmap(),
            widths: font.glyph_metrics(Size::unscaled(), place),
            about,
        })
    }

    fn glyph(&self, letter: char) -> Option<u16> {
        let glyph = self.letters.map(letter)?.to_u32();
        u16::try_from(glyph).ok().filter(|glyph| *glyph != 0)
    }

    fn width(&self, glyph: u16) -> f32 {
        self.widths
            .advance_width(GlyphId::from(glyph))
            .unwrap_or(0.0)
            / f32::from(self.about.units_per_em)
    }
}

struct Paper<'a> {
    faces: Vec<Option<Face<'a>>>,
    glyphs: Vec<GlyphRemapper>,
    letters: Vec<BTreeMap<u16, (char, u16)>>,
    missing: BTreeSet<char>,
    pages: Vec<String>,
    y: f32,
}

impl Paper<'_> {
    fn face_of(&mut self, wanted: usize, letter: char) -> (usize, u16) {
        let spare = self.faces.len() - 1;
        for place in [wanted, 0, spare] {
            let found = self.faces[place]
                .as_ref()
                .and_then(|face| face.glyph(letter));
            if let Some(glyph) = found {
                return (place, glyph);
            }
        }
        self.missing.insert(letter);
        (0, 0)
    }

    fn advance(&self, place: usize, glyph: u16) -> f32 {
        self.faces[place]
            .as_ref()
            .map_or(0.5, |face| face.width(glyph))
    }

    fn measure(&mut self, font: usize, text: &str, size: f32) -> f32 {
        text.chars()
            .map(|letter| {
                let (place, glyph) = self.face_of(font, letter);
                self.advance(place, glyph) * size
            })
            .sum()
    }

    fn wrap(&mut self, text: &str, size: f32, width: f32, strong: bool) -> Vec<Line> {
        let mut lines: Vec<Line> = vec![Vec::new()];
        let mut used = 0.0;
        for (style, text) in runs(text) {
            let font = font_of(style, strong);
            for word in text.split_inclusive(char::is_whitespace) {
                let word: String = word
                    .chars()
                    .map(|c| if c.is_whitespace() { ' ' } else { c })
                    .collect();
                let wide = self.measure(font, word.trim_end(), size);
                if used + wide > width && used > 0.0 {
                    lines.push(Vec::new());
                    used = 0.0;
                }
                if wide <= width {
                    used += self.measure(font, &word, size);
                    add(&mut lines, font, &word);
                    continue;
                }
                for letter in word.chars() {
                    let step = self.measure(font, letter.encode_utf8(&mut [0; 4]), size);
                    if used + step > width {
                        lines.push(Vec::new());
                        used = 0.0;
                    }
                    used += step;
                    add(&mut lines, font, letter.encode_utf8(&mut [0; 4]));
                }
            }
        }
        lines
    }

    fn need(&mut self, height: f32) {
        if self.pages.is_empty() || self.y - height < MARGIN {
            self.pages.push(String::new());
            self.y = HEIGHT - MARGIN;
        }
    }

    fn space(&mut self, height: f32) {
        self.y -= height;
    }

    fn ink(&mut self, text: &str) {
        if let Some(page) = self.pages.last_mut() {
            page.push_str(text);
        }
    }

    fn write(&mut self, x: f32, y: f32, size: f32, line: &Line) {
        let mut x = x;
        for (font, text) in line {
            let mut open: Option<(usize, String, f32)> = None;
            for letter in text.chars() {
                let (place, glyph) = self.face_of(*font, letter);
                let wide = self.advance(place, glyph) * size;
                let id = self.glyphs[place].remap(glyph);
                self.letters[place].entry(id).or_insert((letter, glyph));
                match &mut open {
                    Some((same, codes, reach)) if *same == place => {
                        let _ = write!(codes, "{id:04X}");
                        *reach += wide;
                    }
                    _ => {
                        if let Some((place, codes, reach)) = open.take() {
                            self.put(place, size, x, y, &codes);
                            x += reach;
                        }
                        open = Some((place, format!("{id:04X}"), wide));
                    }
                }
            }
            if let Some((place, codes, reach)) = open {
                self.put(place, size, x, y, &codes);
                x += reach;
            }
        }
    }

    fn put(&mut self, place: usize, size: f32, x: f32, y: f32, codes: &str) {
        self.ink(&format!(
            "BT /F{place} {size} Tf {x:.2} {y:.2} Td <{codes}> Tj ET\n"
        ));
    }

    fn rule(&mut self, y: f32, weight: f32) {
        let end = WIDTH - MARGIN;
        self.ink(&format!(
            "{weight} w 0.6 G {MARGIN} {y:.2} m {end} {y:.2} l S 0 G\n"
        ));
    }

    fn lines(&mut self, text: &str, x: f32, size: f32, strong: bool) {
        let step = size * LEADING;
        for line in self.wrap(text, size, WIDTH - MARGIN - x, strong) {
            self.need(step);
            self.write(x, self.y - size, size, &line);
            self.space(step);
        }
    }

    fn table(&mut self, rows: &[Vec<String>]) {
        let columns = rows.iter().map(Vec::len).max().unwrap_or(1).max(1);
        let size = 9.5;
        let step = size * LEADING;
        let mut widths = vec![24.0_f32; columns];
        for (index, row) in rows.iter().enumerate() {
            for (column, cell) in row.iter().enumerate() {
                let wide = self.measure(usize::from(index == 0), cell, size) + 12.0;
                widths[column] = widths[column].max(wide);
            }
        }
        let room = WIDTH - 2.0 * MARGIN;
        let all: f32 = widths.iter().sum();
        if all > room {
            let fair = room / f32::from(u16::try_from(columns).unwrap_or(u16::MAX));
            let spare: f32 = widths.iter().map(|wide| (fair - wide).max(0.0)).sum();
            let over: f32 = widths.iter().map(|wide| (wide - fair).max(0.0)).sum();
            for wide in &mut widths {
                if *wide > fair {
                    *wide = fair + (*wide - fair) / over * spare;
                }
            }
        }
        self.need(step * 2.0);
        self.rule(self.y, 0.7);
        for (index, row) in rows.iter().enumerate() {
            let cells: Vec<Vec<Line>> = (0..columns)
                .map(|column| {
                    let text = row.get(column).map_or("", String::as_str);
                    self.wrap(text, size, widths[column] - 8.0, index == 0)
                })
                .collect();
            self.space(4.0);
            for number in 0..cells.iter().map(Vec::len).max().unwrap_or(1) {
                self.need(step);
                let mut x = MARGIN + 4.0;
                for (column, cell) in cells.iter().enumerate() {
                    if let Some(line) = cell.get(number) {
                        self.write(x, self.y - size, size, line);
                    }
                    x += widths[column];
                }
                self.space(step);
            }
            self.space(2.0);
            self.rule(self.y, if index == 0 { 0.7 } else { 0.3 });
        }
        self.space(10.0);
    }

    fn block(&mut self, block: &Block) {
        match block {
            Block::Heading(level, line) => {
                let size = [20.0, 16.0, 13.5, 12.0, 11.0, 10.5][level.saturating_sub(1).min(5)];
                self.need(size * 4.0);
                if self.y < HEIGHT - MARGIN {
                    self.space(size * 0.6);
                }
                self.lines(line, MARGIN, size, true);
                self.space(4.0);
            }
            Block::Text(line) => {
                self.lines(line, MARGIN, BODY, false);
                self.space(7.0);
            }
            Block::Item(depth, mark, line) => {
                let left = MARGIN + 18.0 * f32::from(u8::try_from(*depth).unwrap_or(6));
                self.need(BODY * LEADING);
                self.write(left, self.y - BODY, BODY, &vec![(0, mark.clone())]);
                self.lines(line, left + 18.0, BODY, false);
                self.space(2.0);
            }
            Block::Code(lines) => {
                let size = 9.0;
                let step = size * 1.35;
                for line in lines {
                    let line = line.replace('\t', "    ");
                    let letters: Vec<char> = line.chars().collect();
                    let each = self.measure(4, "0", size).max(1.0);
                    let mut fits = 1;
                    while f32::from(u16::try_from(fits + 1).unwrap_or(u16::MAX)) * each
                        < WIDTH - 2.0 * MARGIN - 12.0
                    {
                        fits += 1;
                    }
                    for part in letters
                        .chunks(fits)
                        .chain(letters.is_empty().then_some(&[][..]))
                    {
                        self.need(step);
                        self.write(
                            MARGIN + 8.0,
                            self.y - size,
                            size,
                            &vec![(4, part.iter().collect())],
                        );
                        self.space(step);
                    }
                }
                self.space(8.0);
            }
            Block::Table(rows) => self.table(rows),
            Block::Rule => {
                self.need(14.0);
                self.rule(self.y - 5.0, 0.6);
                self.space(14.0);
            }
        }
    }
}

fn font_of(style: Style, strong: bool) -> usize {
    if style.code {
        4
    } else {
        usize::from(style.bold || strong) + 2 * usize::from(style.italic)
    }
}

fn add(lines: &mut [Line], font: usize, text: &str) {
    let Some(line) = lines.last_mut() else {
        return;
    };
    match line.last_mut() {
        Some((same, open)) if *same == font => open.push_str(text),
        _ => line.push((font, text.to_owned())),
    }
}

fn embed(
    document: &mut Document,
    face: &Face<'_>,
    data: &[u8],
    glyphs: &GlyphRemapper,
    letters: &BTreeMap<u16, (char, u16)>,
    number: usize,
) -> Result<ObjectId, ToolError> {
    let small = subsetter::subset(data, 0, glyphs).map_err(|error| failed(error.to_string()))?;
    let about = &face.about;
    let unit = 1000.0 / f64::from(about.units_per_em);
    let scaled = |value: f32| Object::Real(f64::from(value) * unit);
    let name = format!(
        "BARRY{}+Text{number}",
        char::from(b'A' + u8::try_from(number).unwrap_or(0))
    );
    let mut map = "/CIDInit /ProcSet findresource begin 12 dict begin begincmap /CMapName /Text def /CMapType 2 def 1 begincodespacerange <0000> <FFFF> endcodespacerange\n".to_owned();
    let mut widths = Vec::new();
    let rows: Vec<(&u16, &(char, u16))> = letters.iter().collect();
    for part in rows.chunks(100) {
        let _ = writeln!(map, "{} beginbfchar", part.len());
        for (id, (letter, glyph)) in part {
            let mut units = [0; 2];
            let mut code = String::new();
            for unit in letter.encode_utf16(&mut units) {
                let _ = write!(code, "{unit:04X}");
            }
            let _ = writeln!(map, "<{id:04X}> <{code}>");
            widths.push(Object::Integer(i64::from(**id)));
            let width = f64::from(face.width(*glyph)) * 1000.0;
            widths.push(Object::Array(vec![Object::Real(width)]));
        }
        map.push_str("endbfchar\n");
    }
    map.push_str("endcmap end end");
    let length = i64::try_from(small.len()).unwrap_or(i64::MAX);
    let file = document.add_object(Stream::new(dictionary! { "Length1" => length }, small));
    let unicode = document.add_object(Stream::new(Dictionary::new(), map.into_bytes()));
    let bounds = about.bounds.unwrap_or_default();
    let descriptor = document.add_object(dictionary! {
        "Type" => "FontDescriptor",
        "FontName" => Object::Name(name.clone().into_bytes()),
        "Flags" => 4,
        "FontBBox" => vec![scaled(bounds.x_min), scaled(bounds.y_min), scaled(bounds.x_max), scaled(bounds.y_max)],
        "ItalicAngle" => Object::Real(f64::from(about.italic_angle)),
        "Ascent" => scaled(about.ascent),
        "Descent" => scaled(about.descent),
        "CapHeight" => scaled(about.cap_height.unwrap_or(about.ascent)),
        "StemV" => 80,
        "FontFile2" => file,
    });
    let inner = document.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "CIDFontType2",
        "BaseFont" => Object::Name(name.clone().into_bytes()),
        "CIDSystemInfo" => dictionary! {
            "Registry" => Object::string_literal("Adobe"),
            "Ordering" => Object::string_literal("Identity"),
            "Supplement" => 0,
        },
        "FontDescriptor" => descriptor,
        "W" => widths,
        "CIDToGIDMap" => "Identity",
    });
    Ok(document.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type0",
        "BaseFont" => Object::Name(name.into_bytes()),
        "Encoding" => "Identity-H",
        "DescendantFonts" => vec![Object::Reference(inner)],
        "ToUnicode" => unicode,
    }))
}

fn title_text(title: &str) -> Object {
    let mut bytes = vec![0xfe, 0xff];
    bytes.extend(title.encode_utf16().flat_map(u16::to_be_bytes));
    Object::String(bytes, lopdf::StringFormat::Hexadecimal)
}

pub(super) fn render(blocks: &[Block], title: &str) -> Result<(Vec<u8>, String), ToolError> {
    if blocks.is_empty() {
        return Err(invalid("there is no text to write"));
    }
    let files: Vec<Option<Vec<u8>>> = FACES.iter().map(|names| font_file(names)).collect();
    let faces: Vec<Option<Face<'_>>> = files
        .iter()
        .map(|data| Face::open(data.as_deref()?))
        .collect();
    if faces[0].is_none() {
        return Err(failed("no usable font was found on this computer"));
    }
    let mut paper = Paper {
        glyphs: vec![GlyphRemapper::new(); faces.len()],
        letters: vec![BTreeMap::new(); faces.len()],
        faces,
        missing: BTreeSet::new(),
        pages: Vec::new(),
        y: 0.0,
    };
    paper.need(0.0);
    for block in blocks {
        paper.block(block);
    }
    let pages = std::mem::take(&mut paper.pages);
    let total = pages.len();
    let mut document = Document::with_version("1.5");
    let tree = document.new_object_id();
    let resources = document.new_object_id();
    let mut kids = Vec::new();
    for (index, page) in pages.into_iter().enumerate() {
        paper.pages = vec![page];
        let label = format!("{} / {total}", index + 1);
        let wide = paper.measure(0, &label, 8.0);
        paper.write((WIDTH - wide) / 2.0, 30.0, 8.0, &vec![(0, label)]);
        let content = paper.pages.concat().into_bytes();
        let content = document.add_object(Stream::new(Dictionary::new(), content));
        kids.push(Object::Reference(document.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => tree,
            "MediaBox" => vec![
                0.into(),
                0.into(),
                Object::Real(f64::from(WIDTH)),
                Object::Real(f64::from(HEIGHT)),
            ],
            "Resources" => resources,
            "Contents" => content,
        })));
    }
    let mut fonts = Dictionary::new();
    for (index, face) in paper.faces.iter().enumerate() {
        let (Some(face), Some(data)) = (face, &files[index]) else {
            continue;
        };
        if paper.letters[index].is_empty() {
            continue;
        }
        let id = embed(
            &mut document,
            face,
            data,
            &paper.glyphs[index],
            &paper.letters[index],
            index,
        )?;
        fonts.set(format!("F{index}"), id);
    }
    document
        .objects
        .insert(resources, dictionary! { "Font" => fonts }.into());
    let count = i64::try_from(total).unwrap_or(i64::MAX);
    document.objects.insert(
        tree,
        dictionary! { "Type" => "Pages", "Kids" => kids, "Count" => count }.into(),
    );
    let catalog = document.add_object(dictionary! { "Type" => "Catalog", "Pages" => tree });
    let about = document.add_object(dictionary! {
        "Title" => title_text(title),
        "Producer" => Object::string_literal("Barry Harness"),
    });
    document.trailer.set("Root", catalog);
    document.trailer.set("Info", about);
    document.compress();
    let mut bytes = Vec::new();
    document
        .save_to(&mut bytes)
        .map_err(|error| failed(error.to_string()))?;
    let mut about = if total == 1 {
        "1 page".to_owned()
    } else {
        format!("{total} pages")
    };
    if !paper.missing.is_empty() {
        let _ = write!(
            about,
            ". The fonts on this computer have no shape for: {}",
            paper.missing.iter().take(30).collect::<String>()
        );
    }
    Ok((bytes, about))
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;

    use super::{super::office::blocks, render};

    #[test]
    fn a_long_turkish_text_can_be_read_back() {
        let mut text = "# Başlık İğne\n\nŞu **kalın ğ** ve *eğik* ve `kod` yazısı.\n\n- bir\n- iki\n\n| Ad | Yaş |\n|--|--|\n| Işıl | 30 |\n\n```\nlet x = 1;\n```\n\n".to_owned();
        for number in 0..120 {
            let _ = write!(
                text,
                "Paragraf {number} çok uzun bir satır olarak devam eder.\n\n"
            );
        }
        let (bytes, about) = render(&blocks(&text), "Başlık").unwrap();
        assert!(bytes.len() < 400_000, "{}", bytes.len());
        assert!(
            !about.starts_with("1 page") && !about.contains("no shape"),
            "{about}"
        );
        let read = pdf_extract::extract_text_from_mem(&bytes).unwrap();
        for wanted in [
            "Başlık İğne",
            "kalın ğ",
            "Işıl",
            "let x = 1;",
            "Paragraf 119",
        ] {
            assert!(read.contains(wanted), "{wanted}\n{read}");
        }
    }
}
