use std::fmt::Write as _;
use std::{fs::File, sync::Arc};

use parquet::{
    file::reader::{FileReader, SerializedFileReader},
    record::Field,
    schema::types::Type,
};
use serde_json::{Map, Value, json};

use super::{
    Entry, Outcome, Run, ToolContext, change, clip, count, existing, extension, failed, input,
    invalid, limit, name_of, strings, tables, tool,
};
use crate::{guard::ToolError, optional_string, string_arg};

pub(super) const TOOLS: &[Entry] = &[
    tool!(Read "data_table" "parquet", "Read a Parquet file: its columns, types, row count and rows.", "path* s .parquet file; columns l Columns to show, default all; offset i Rows to skip; limit i Most rows, default 20", Run::Local(parquet)),
    tool!(Write "data_table" "chart", "Draw a bar, line, area, scatter or pie chart from a table as an SVG picture.", "from s Table file in the project; text s Table text instead of a file; kind* bar|line|area|scatter|pie Chart; x* s Column for the labels or the horizontal axis; y* l Number columns to draw, at most 8; title s Title; to* s New .svg file", Run::Local(chart)),
    tool!(Read "data_table" "generate", "Make rows of realistic test data as CSV, JSON or SQL. The same seed gives the same rows.", "columns* l Columns as name:kind; kinds are id, uuid, first_name, last_name, full_name, email, phone, company, city, country, street, word, sentence, boolean, integer 1-100, number 0-1, date 2020-2025, time, choice red,green,blue and sequence; rows i Number of rows, default 20, at most 5000; format csv|json|sql Default csv; table s Table name for sql; language en|tr Names and places, default en; seed i Default 1", Run::Local(generate)),
];

const COLOURS: [&str; 8] = [
    "#2563eb", "#d97706", "#059669", "#db2777", "#7c3aed", "#0891b2", "#65a30d", "#6b7280",
];

fn describe(node: &Type, depth: usize, rows: &mut Vec<String>) {
    let about = node.get_basic_info();
    let kind = if node.is_primitive() {
        about.logical_type_ref().map_or_else(
            || node.get_physical_type().to_string(),
            |logical| format!("{logical:?}"),
        )
    } else {
        "group".to_owned()
    };
    if depth > 0 {
        let how = if about.has_repetition() {
            format!(", {}", about.repetition().to_string().to_lowercase())
        } else {
            String::new()
        };
        rows.push(format!(
            "{}{}: {kind}{how}",
            "  ".repeat(depth),
            about.name()
        ));
    }
    if node.is_group() && depth < 6 {
        for part in node.get_fields() {
            describe(part, depth + 1, rows);
        }
    }
}

fn parquet(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let path = existing(context, args, "path")?;
    let wrong = |error: parquet::errors::ParquetError| {
        invalid(format!("the Parquet file cannot be read: {error}"))
    };
    let file = File::open(&path).map_err(|error| failed(error.to_string()))?;
    let reader = SerializedFileReader::new(file).map_err(wrong)?;
    let about = reader.metadata().file_metadata();
    let schema = about.schema();
    let mut text = format!(
        "{} rows in {} row groups, written by {}",
        about.num_rows(),
        reader.metadata().num_row_groups(),
        about.created_by().unwrap_or("an unknown program")
    );
    let mut columns = Vec::new();
    describe(schema, 0, &mut columns);
    for column in columns.iter().take(300) {
        let _ = write!(text, "\n{column}");
    }
    let wanted = strings(args, "columns");
    let shape = if wanted.is_empty() {
        None
    } else {
        let mut fields = Vec::new();
        for name in &wanted {
            let field = schema
                .get_fields()
                .iter()
                .find(|field| field.name() == name)
                .ok_or_else(|| invalid(format!("there is no column {name}")))?;
            fields.push(Arc::clone(field));
        }
        Some(
            Type::group_type_builder(schema.name())
                .with_fields(fields)
                .build()
                .map_err(wrong)?,
        )
    };
    let skip = count(args, "offset", 0)?;
    let most = limit(args, 20)?;
    let mut rows = reader.get_row_iter(shape).map_err(wrong)?.skip(skip);
    text.push('\n');
    for index in 0..most {
        super::check(context)?;
        let Some(row) = rows.next() else {
            break;
        };
        let row = row.map_err(wrong)?;
        let cells: Vec<String> = row
            .get_column_iter()
            .map(|(name, field)| {
                let value = match field {
                    Field::Str(text) => text.clone(),
                    Field::Bytes(bytes) => format!("({} bytes)", bytes.len()),
                    other => other.to_string(),
                };
                format!("{name}={}", clip(&value.replace(['\r', '\n'], " ")))
            })
            .collect();
        let _ = write!(text, "\n{}: {}", skip + index + 1, cells.join(" | "));
    }
    Ok(text)
}

fn safe(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .chars()
        .filter(|c| !c.is_control())
        .collect()
}

fn number(cell: &str) -> Option<f64> {
    let cell = cell.trim();
    cell.parse()
        .or_else(|_| cell.replace(',', ".").parse())
        .ok()
        .filter(|number: &f64| number.is_finite())
}

fn step_of(range: f64) -> f64 {
    let rough = range / 5.0;
    let power = 10_f64.powf(rough.log10().floor());
    let share = rough / power;
    let step = if share > 5.0 {
        10.0
    } else if share > 2.0 {
        5.0
    } else if share > 1.0 {
        2.0
    } else {
        1.0
    };
    step * power
}

fn short(value: f64) -> String {
    let size = value.abs();
    let trim = |text: String| {
        if text.contains('.') {
            text.trim_end_matches('0').trim_end_matches('.').to_owned()
        } else {
            text
        }
    };
    if size >= 1e15 {
        format!("{value:.2e}")
    } else if size >= 1e9 {
        trim(format!("{:.2}", value / 1e9)) + "B"
    } else if size >= 1e6 {
        trim(format!("{:.2}", value / 1e6)) + "M"
    } else if size >= 1e4 {
        trim(format!("{:.1}", value / 1e3)) + "K"
    } else if size >= 1.0 || size == 0.0 {
        trim(format!("{value:.2}"))
    } else if size >= 0.001 {
        trim(format!("{value:.4}"))
    } else {
        format!("{value:.2e}")
    }
}

struct Plot {
    title: String,
    labels: Vec<String>,
    series: Vec<(String, Vec<Option<f64>>)>,
}

const WIDE: f64 = 800.0;
const HIGH: f64 = 460.0;
const LEFT: f64 = 70.0;
const RIGHT: f64 = 776.0;
const TOP: f64 = 74.0;
const BOTTOM: f64 = 390.0;

fn frame(plot: &Plot) -> String {
    let mut text = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {WIDE} {HIGH}\" font-family=\"system-ui, sans-serif\" font-size=\"12\" role=\"img\" aria-label=\"{0}\">\n<rect width=\"{WIDE}\" height=\"{HIGH}\" fill=\"#ffffff\"/>\n<text x=\"{LEFT}\" y=\"30\" font-size=\"17\" font-weight=\"600\" fill=\"#111827\">{0}</text>\n",
        safe(&plot.title).replace('"', "'")
    );
    let mut x = LEFT;
    if plot.series.len() > 1 {
        for (index, (name, _)) in plot.series.iter().enumerate() {
            let name: String = name.chars().take(24).collect();
            let _ = writeln!(
                text,
                "<rect x=\"{x:.0}\" y=\"44\" width=\"10\" height=\"10\" rx=\"2\" fill=\"{}\"/><text x=\"{:.0}\" y=\"53\" fill=\"#374151\">{}</text>",
                COLOURS[index % 8],
                x + 15.0,
                safe(&name)
            );
            x += 34.0 + 7.0 * f64::from(u8::try_from(name.chars().count()).unwrap_or(24));
        }
    }
    text
}

#[allow(clippy::cast_precision_loss)]
fn axes(plot: &Plot, kind: &str) -> (String, f64, f64) {
    let values = plot
        .series
        .iter()
        .flat_map(|(_, values)| values.iter().flatten());
    let (mut low, mut high) = values
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(low, high), value| {
            (low.min(*value), high.max(*value))
        });
    if kind != "scatter" && kind != "line" {
        low = low.min(0.0);
        high = high.max(0.0);
    }
    if high - low < f64::EPSILON * high.abs().max(1.0) {
        high += high.abs().max(1.0);
    }
    let step = step_of(high - low);
    let low = (low / step).floor() * step;
    let high = (high / step).ceil() * step;
    let mut text = String::new();
    let mut mark = low;
    while mark <= high + step / 2.0 {
        let y = BOTTOM - (mark - low) / (high - low) * (BOTTOM - TOP);
        let zero = mark.abs() < step / 1e6;
        let _ = writeln!(
            text,
            "<line x1=\"{LEFT}\" x2=\"{RIGHT}\" y1=\"{y:.1}\" y2=\"{y:.1}\" stroke=\"{}\"/><text x=\"{}\" y=\"{:.1}\" text-anchor=\"end\" fill=\"#6b7280\">{}</text>",
            if zero { "#9ca3af" } else { "#e5e7eb" },
            LEFT - 8.0,
            y + 4.0,
            short(if zero { 0.0 } else { mark })
        );
        mark += step;
    }
    if kind != "scatter" {
        let count = plot.labels.len();
        let each = (RIGHT - LEFT) / count as f64;
        let every = count.div_ceil(12);
        for (index, label) in plot.labels.iter().enumerate().step_by(every) {
            let x = LEFT + each * (index as f64 + 0.5);
            let label: String = label.chars().take(14).collect();
            let _ = writeln!(
                text,
                "<text x=\"{x:.1}\" y=\"{}\" text-anchor=\"middle\" fill=\"#6b7280\">{}</text>",
                BOTTOM + 20.0,
                safe(&label)
            );
        }
    }
    (text, low, high)
}

#[allow(clippy::cast_precision_loss)]
fn drawn(plot: &Plot, kind: &str) -> String {
    let (mut text, low, high) = axes(plot, kind);
    let y = |value: f64| BOTTOM - (value - low) / (high - low) * (BOTTOM - TOP);
    let each = (RIGHT - LEFT) / plot.labels.len() as f64;
    let ground = y(0.0_f64.clamp(low, high));
    let bars = plot.series.len() as f64;
    for (index, (name, values)) in plot.series.iter().enumerate() {
        let colour = COLOURS[index % 8];
        let mut path = String::new();
        let mut first = None;
        let mut last = 0.0;
        for (place, value) in values.iter().enumerate() {
            let Some(value) = value else {
                continue;
            };
            let middle = LEFT + each * (place as f64 + 0.5);
            let tip = format!(
                "<title>{} {}: {value}</title>",
                safe(&plot.labels[place]),
                safe(name)
            );
            if kind == "bar" {
                let wide = each * 0.76 / bars;
                let x = middle - each * 0.38 + wide * index as f64;
                let top = y(*value).min(ground);
                let _ = writeln!(
                    text,
                    "<rect x=\"{x:.1}\" y=\"{top:.1}\" width=\"{:.1}\" height=\"{:.1}\" fill=\"{colour}\">{tip}</rect>",
                    (wide - 1.0).max(0.5),
                    (y(*value) - ground).abs()
                );
                continue;
            }
            let _ = write!(
                path,
                "{}{middle:.1},{:.1} ",
                if first.is_none() { "M" } else { "L" },
                y(*value)
            );
            first.get_or_insert(middle);
            last = middle;
            if values.len() <= 60 {
                let _ = writeln!(
                    text,
                    "<circle cx=\"{middle:.1}\" cy=\"{:.1}\" r=\"3\" fill=\"{colour}\">{tip}</circle>",
                    y(*value)
                );
            }
        }
        if let Some(first) = first {
            if kind == "area" {
                let _ = writeln!(
                    text,
                    "<path d=\"{path}L{last:.1},{ground:.1} L{first:.1},{ground:.1} Z\" fill=\"{colour}\" fill-opacity=\"0.18\"/>"
                );
            }
            let _ = writeln!(
                text,
                "<path d=\"{path}\" fill=\"none\" stroke=\"{colour}\" stroke-width=\"2\" stroke-linejoin=\"round\"/>"
            );
        }
    }
    text
}

fn scattered(plot: &Plot) -> Result<String, ToolError> {
    let places: Vec<Option<f64>> = plot.labels.iter().map(|label| number(label)).collect();
    let (low, high) = places
        .iter()
        .flatten()
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(low, high), x| {
            (low.min(*x), high.max(*x))
        });
    if low > high {
        return Err(invalid("the x column needs numbers for a scatter chart"));
    }
    let high = if high > low { high } else { low + 1.0 };
    let (mut text, bottom, top) = axes(plot, "scatter");
    let step = step_of(high - low);
    let mut mark = (low / step).ceil() * step;
    let place = |x: f64| LEFT + 8.0 + (x - low) / (high - low) * (RIGHT - LEFT - 16.0);
    while mark <= high {
        let _ = writeln!(
            text,
            "<text x=\"{:.1}\" y=\"{}\" text-anchor=\"middle\" fill=\"#6b7280\">{}</text>",
            place(mark),
            BOTTOM + 20.0,
            short(mark)
        );
        mark += step;
    }
    for (index, (_, values)) in plot.series.iter().enumerate() {
        for (x, y) in places
            .iter()
            .zip(values)
            .filter_map(|(x, y)| Some(((*x)?, (*y)?)))
        {
            let high = BOTTOM - (y - bottom) / (top - bottom) * (BOTTOM - TOP);
            let _ = writeln!(
                text,
                "<circle cx=\"{:.1}\" cy=\"{high:.1}\" r=\"3.5\" fill=\"{}\" fill-opacity=\"0.7\"><title>{x}, {y}</title></circle>",
                place(x),
                COLOURS[index % 8]
            );
        }
    }
    Ok(text)
}

fn pie(plot: &Plot) -> Result<String, ToolError> {
    let mut parts: Vec<(String, f64)> = plot
        .labels
        .iter()
        .zip(&plot.series[0].1)
        .filter_map(|(label, value)| Some((label.clone(), (*value)?)))
        .filter(|(_, value)| *value != 0.0)
        .collect();
    if parts.is_empty() || parts.iter().any(|(_, value)| *value < 0.0) {
        return Err(invalid("a pie chart needs positive numbers"));
    }
    parts.sort_by(|a, b| b.1.total_cmp(&a.1));
    if parts.len() > 8 {
        let rest: f64 = parts.drain(7..).map(|(_, value)| value).sum();
        parts.push(("Other".to_owned(), rest));
    }
    let total: f64 = parts.iter().map(|(_, value)| value).sum();
    let (cx, cy, r) = (250.0, 240.0, 150.0);
    let mut text = String::new();
    let mut angle = -std::f64::consts::FRAC_PI_2;
    let mut y = 120.0;
    for (index, (label, value)) in parts.iter().enumerate() {
        let share = value / total;
        let colour = COLOURS[index % 8];
        let end = angle + share * std::f64::consts::TAU;
        if parts.len() == 1 {
            let _ = writeln!(
                text,
                "<circle cx=\"{cx}\" cy=\"{cy}\" r=\"{r}\" fill=\"{colour}\"/>"
            );
        } else {
            let _ = writeln!(
                text,
                "<path d=\"M{cx},{cy} L{:.2},{:.2} A{r},{r} 0 {} 1 {:.2},{:.2} Z\" fill=\"{colour}\" stroke=\"#ffffff\" stroke-width=\"2\"/>",
                cx + r * angle.cos(),
                cy + r * angle.sin(),
                u8::from(share > 0.5),
                cx + r * end.cos(),
                cy + r * end.sin()
            );
        }
        let label: String = label.chars().take(32).collect();
        let _ = writeln!(
            text,
            "<rect x=\"460\" y=\"{:.0}\" width=\"12\" height=\"12\" rx=\"2\" fill=\"{colour}\"/><text x=\"480\" y=\"{:.0}\" fill=\"#374151\">{}: {} ({:.1}%)</text>",
            y - 10.0,
            y,
            safe(&label),
            short(*value),
            share * 100.0
        );
        angle = end;
        y += 26.0;
    }
    Ok(text)
}

fn chart(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let kind = string_arg(args, "kind")?;
    let to = string_arg(args, "to")?;
    if extension(std::path::Path::new(&to)) != "svg" {
        return Err(invalid("to must end in .svg"));
    }
    let table = json!({"path": args["from"], "text": args["text"]});
    let from = args["from"]
        .as_str()
        .map_or_default(|name| extension(std::path::Path::new(name)));
    let mut rows = tables::rows(&input(context, &table)?, &from)?;
    let head = rows.remove(0);
    let column = |name: &str| {
        head.iter()
            .position(|known| crate::finder::fold(known) == crate::finder::fold(name))
            .ok_or_else(|| {
                invalid(format!(
                    "there is no column {name}; the columns are {}",
                    head.join(", ")
                ))
            })
    };
    let x = column(&string_arg(args, "x")?)?;
    let names = strings(args, "y");
    if names.is_empty() || names.len() > 8 {
        return Err(invalid("y needs 1 to 8 columns"));
    }
    if rows.is_empty() || rows.len() > 2_000 {
        return Err(invalid(
            "a chart needs 1 to 2000 rows; group the table first",
        ));
    }
    let cell = |row: &Vec<String>, place: usize| row.get(place).cloned().unwrap_or_default();
    let mut series = Vec::new();
    for name in names {
        let place = column(&name)?;
        let values: Vec<Option<f64>> = rows.iter().map(|row| number(&cell(row, place))).collect();
        if values.iter().all(Option::is_none) {
            return Err(invalid(format!("the column {name} holds no numbers")));
        }
        series.push((name, values));
    }
    let plot = Plot {
        title: optional_string(args, "title")?.unwrap_or_default(),
        labels: rows.iter().map(|row| cell(row, x)).collect(),
        series,
    };
    let body = match kind.as_str() {
        "pie" => pie(&plot)?,
        "scatter" => scattered(&plot)?,
        kind => drawn(&plot, kind),
    };
    let head = if kind == "pie" {
        frame(&Plot {
            title: plot.title.clone(),
            labels: Vec::new(),
            series: Vec::new(),
        })
    } else {
        frame(&plot)
    };
    let path = change::fresh(context, args, false)?;
    std::fs::write(&path, format!("{head}{body}</svg>\n"))
        .map_err(|error| failed(error.to_string()))?;
    crate::cache::invalidate(&path);
    Ok(format!(
        "Wrote {} from {} rows",
        name_of(context, &path),
        plot.labels.len()
    ))
}

struct Dice(u64);

impl Dice {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut value = self.0;
        value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        value ^ (value >> 31)
    }

    fn within(&mut self, low: i64, high: i64) -> i64 {
        let size = high.abs_diff(low).saturating_add(1);
        low.saturating_add_unsigned(self.next() % size)
    }

    fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
        let place = usize::try_from(self.next() % items.len().max(1) as u64).unwrap_or(0);
        items.get(place).copied().unwrap_or_default()
    }
}

struct Words {
    first: &'static [&'static str],
    last: &'static [&'static str],
    cities: &'static [&'static str],
    streets: &'static [&'static str],
    companies: &'static [&'static str],
    plain: &'static [&'static str],
}

const ENGLISH: Words = Words {
    first: &[
        "Olivia", "Noah", "Amelia", "Liam", "Sophia", "Ethan", "Grace", "Lucas", "Hannah",
        "Daniel", "Chloe", "Samuel", "Maya", "Owen", "Ruby", "Isaac",
    ],
    last: &[
        "Carter", "Hughes", "Bennett", "Foster", "Murphy", "Reed", "Sullivan", "Walsh", "Price",
        "Grant", "Ellis", "Morgan", "Shaw", "Doyle", "Pearson", "Lane",
    ],
    cities: &[
        "Boston", "Leeds", "Denver", "Bristol", "Austin", "Dublin", "Seattle", "Cardiff",
        "Toronto", "Perth",
    ],
    streets: &[
        "Oak Street",
        "Mill Lane",
        "Station Road",
        "Park Avenue",
        "River Walk",
        "High Street",
        "Maple Drive",
    ],
    companies: &[
        "Northwind",
        "Bluefield",
        "Oakridge",
        "Silverline",
        "Harbor",
        "Brightway",
        "Stonebridge",
        "Clearview",
    ],
    plain: &[
        "amber", "bridge", "candle", "delta", "ember", "forest", "garden", "harbor", "island",
        "journey", "kettle", "lantern", "meadow", "notebook", "orchard", "pocket",
    ],
};
const TURKISH: Words = Words {
    first: &[
        "Zeynep", "Mehmet", "Elif", "Emre", "Ayşe", "Burak", "İpek", "Çağrı", "Şule", "Ömer",
        "Gülşen", "Kaan", "Defne", "Uğur", "Nazlı", "Yiğit",
    ],
    last: &[
        "Yılmaz", "Kaya", "Demir", "Şahin", "Çelik", "Yıldız", "Öztürk", "Aydın", "Arslan",
        "Doğan", "Kılıç", "Aslan", "Güneş", "Işık", "Koç", "Uçar",
    ],
    cities: &[
        "İstanbul",
        "Ankara",
        "İzmir",
        "Bursa",
        "Antalya",
        "Eskişehir",
        "Trabzon",
        "Çanakkale",
        "Muğla",
        "Şanlıurfa",
    ],
    streets: &[
        "Atatürk Caddesi",
        "Çınar Sokak",
        "İnönü Caddesi",
        "Gül Sokak",
        "Cumhuriyet Caddesi",
        "Işık Sokak",
    ],
    companies: &[
        "Anadolu",
        "Yıldız",
        "Çınar",
        "Ege",
        "Boğaziçi",
        "Güneş",
        "Toros",
        "Karadeniz",
    ],
    plain: &[
        "deniz",
        "kitap",
        "ağaç",
        "yıldız",
        "çiçek",
        "köprü",
        "bahçe",
        "ışık",
        "yağmur",
        "şehir",
        "gökyüzü",
        "orman",
        "kalem",
        "rüzgâr",
    ],
};

fn plain(text: &str) -> String {
    text.chars()
        .filter_map(|letter| match letter {
            'ş' | 'Ş' => Some('s'),
            'ç' | 'Ç' => Some('c'),
            'ğ' | 'Ğ' => Some('g'),
            'ı' | 'İ' => Some('i'),
            'ö' | 'Ö' => Some('o'),
            'ü' | 'Ü' => Some('u'),
            letter if letter.is_ascii_alphanumeric() => Some(letter.to_ascii_lowercase()),
            _ => None,
        })
        .collect()
}

fn range(text: &str, default: (i64, i64)) -> Result<(i64, i64), ToolError> {
    if text.is_empty() {
        return Ok(default);
    }
    let cut = text
        .char_indices()
        .skip(1)
        .find(|(_, c)| *c == '-')
        .map(|(at, _)| at);
    let parsed = cut.and_then(|at| {
        Some((
            text[..at].trim().parse().ok()?,
            text[at + 1..].trim().parse().ok()?,
        ))
    });
    parsed
        .filter(|(low, high)| low <= high && high - low < 1_i64 << 53)
        .ok_or_else(|| invalid(format!("{text} is not a range such as 1-100")))
}

#[allow(clippy::cast_precision_loss)]
fn made(
    kind: &str,
    detail: &str,
    row: usize,
    person: (&str, &str),
    words: &Words,
    dice: &mut Dice,
) -> Result<Value, ToolError> {
    let (first, last) = person;
    Ok(match kind {
        "id" | "sequence" => json!(row + 1),
        "uuid" => {
            let (a, b) = (dice.next(), dice.next());
            json!(format!(
                "{:08x}-{:04x}-4{:03x}-{:04x}-{:012x}",
                a >> 32,
                (a >> 16) & 0xffff,
                a & 0xfff,
                0x8000 | ((b >> 48) & 0x3fff),
                b & 0xffff_ffff_ffff
            ))
        }
        "first_name" => json!(first),
        "last_name" => json!(last),
        "full_name" => json!(format!("{first} {last}")),
        "email" => json!(format!(
            "{}.{}{}@example.com",
            plain(first),
            plain(last),
            row + 1
        )),
        "phone" => json!(format!("+1 555 01{:02}", dice.within(0, 99))),
        "company" => json!(dice.pick(words.companies)),
        "city" => json!(dice.pick(words.cities)),
        "country" => {
            json!(dice.pick(&["TR", "US", "GB", "DE", "FR", "IE", "CA", "AU", "NL", "ES"]))
        }
        "street" => json!(format!(
            "{} {}",
            dice.pick(words.streets),
            dice.within(1, 180)
        )),
        "word" => json!(dice.pick(words.plain)),
        "sentence" => {
            let parts: Vec<&str> = (0..dice.within(5, 11))
                .map(|_| dice.pick(words.plain))
                .collect();
            let text = parts.join(" ");
            let head: String = text.chars().take(1).flat_map(char::to_uppercase).collect();
            json!(format!(
                "{head}{}.",
                text.chars().skip(1).collect::<String>()
            ))
        }
        "boolean" => json!(dice.next().is_multiple_of(2)),
        "integer" => {
            let (low, high) = range(detail, (1, 100))?;
            json!(dice.within(low, high))
        }
        "number" => {
            let (low, high) = range(detail, (0, 1))?;
            let share = dice.within(0, 1_000_000) as f64 / 1e6;
            json!(((low as f64 + (high - low) as f64 * share) * 1e3).round() / 1e3)
        }
        "date" => {
            let (low, high) = range(detail, (2020, 2025))?;
            if !(1..=9999).contains(&low) || high > 9999 {
                return Err(invalid("date years must be between 1 and 9999"));
            }
            let start = super::calendar::days(low, 1, 1);
            let end = super::calendar::days(high, 12, 31);
            let (year, month, day) = super::calendar::civil(dice.within(start, end));
            json!(format!("{year:04}-{month:02}-{day:02}"))
        }
        "time" => json!(format!(
            "{:02}:{:02}:{:02}",
            dice.within(0, 23),
            dice.within(0, 59),
            dice.within(0, 59)
        )),
        "choice" => {
            let items: Vec<&str> = detail
                .split(',')
                .map(str::trim)
                .filter(|item| !item.is_empty())
                .collect();
            if items.is_empty() {
                return Err(invalid(
                    "choice needs values, such as status:choice new,paid",
                ));
            }
            json!(dice.pick(&items))
        }
        other => return Err(invalid(format!("{other} is not a known kind of data"))),
    })
}

fn quoted_cell(value: &Value) -> String {
    let text = value
        .as_str()
        .map_or_else(|| value.to_string(), str::to_owned);
    if text.contains([',', '"', '\n']) {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text
    }
}

fn sql_cell(value: &Value) -> String {
    match value {
        Value::String(text) => format!("'{}'", text.replace('\'', "''")),
        other => other.to_string().to_uppercase(),
    }
}

fn generate(_: &ToolContext<'_>, args: &Value) -> Outcome {
    let columns: Vec<(String, String, String)> = strings(args, "columns")
        .iter()
        .map(|column| {
            let (name, kind) = column.split_once(':').unwrap_or((column, column));
            let (kind, detail) = kind.trim().split_once(' ').unwrap_or((kind.trim(), ""));
            (
                name.trim().to_owned(),
                kind.to_owned(),
                detail.trim().to_owned(),
            )
        })
        .collect();
    if columns.is_empty() || columns.len() > 100 || columns.iter().any(|(name, ..)| name.is_empty())
    {
        return Err(invalid("give 1 to 100 columns as name:kind"));
    }
    let words = if args["language"] == "tr" {
        TURKISH
    } else {
        ENGLISH
    };
    let mut dice = Dice(args["seed"].as_u64().unwrap_or(1));
    let mut rows = Vec::new();
    for row in 0..count(args, "rows", 20)?.clamp(1, 5_000) {
        let person = (dice.pick(words.first), dice.pick(words.last));
        let cells: Vec<Value> = columns
            .iter()
            .map(|(_, kind, detail)| made(kind, detail, row, person, &words, &mut dice))
            .collect::<Result<_, _>>()?;
        rows.push(cells);
    }
    let names: Vec<&str> = columns.iter().map(|(name, ..)| name.as_str()).collect();
    match args["format"].as_str().unwrap_or("csv") {
        "json" => {
            let items: Vec<Value> = rows
                .into_iter()
                .map(|row| {
                    let item: Map<String, Value> = names
                        .iter()
                        .map(|name| (*name).to_owned())
                        .zip(row)
                        .collect();
                    Value::Object(item)
                })
                .collect();
            serde_json::to_string_pretty(&items).map_err(|error| failed(error.to_string()))
        }
        "sql" => {
            let quote = |name: &str| format!("\"{}\"", name.replace('"', "\"\""));
            let table =
                quote(&optional_string(args, "table")?.unwrap_or_else(|| "test_data".to_owned()));
            let names: Vec<String> = names.iter().map(|name| quote(name)).collect();
            Ok(rows
                .iter()
                .map(|row| {
                    let cells: Vec<String> = row.iter().map(sql_cell).collect();
                    format!(
                        "INSERT INTO {table} ({}) VALUES ({});",
                        names.join(", "),
                        cells.join(", ")
                    )
                })
                .collect::<Vec<_>>()
                .join("\n"))
        }
        _ => {
            let head: Vec<String> = names.iter().map(|name| quoted_cell(&json!(name))).collect();
            let rows = rows
                .iter()
                .map(|row| row.iter().map(quoted_cell).collect::<Vec<_>>().join(","));
            Ok(std::iter::once(head.join(","))
                .chain(rows)
                .collect::<Vec<_>>()
                .join("\n"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{range, short, step_of};

    #[test]
    fn axis_steps_are_round_numbers() {
        for (size, step) in [(100.0, 20.0), (7.0, 2.0), (0.3, 0.1), (5e6, 1e6)] {
            assert!(
                (step_of(size) - step).abs() < step / 1e6,
                "{size}: {}",
                step_of(size)
            );
        }
        assert_eq!(short(1_500_000.0), "1.5M");
        assert_eq!(short(12_000.0), "12K");
        assert_eq!(short(100.0), "100");
        assert_eq!(short(0.5), "0.5");
    }

    #[test]
    fn ranges_may_start_below_zero() {
        assert_eq!(range("-5-10", (0, 0)).unwrap(), (-5, 10));
        assert_eq!(range("", (1, 2)).unwrap(), (1, 2));
        assert!(range("9-1", (0, 0)).is_err());
    }
}
