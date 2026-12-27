// SPDX-FileCopyrightText: 2026 Robin Petereit
// SPDX-License-Identifier: Apache-2.0

//! JMC's XML files: parameters, monitor registers and alarm texts.
//!
//! The files are read from the user's copy of the vendor software. Field names
//! differ between drive families, so every field is looked up by its aliases.

use std::collections::{BTreeMap, HashMap};
use std::ops::Range;
use std::path::{Path, PathBuf};

/// Lower-case field name and trimmed text.
type Fields<'a> = BTreeMap<String, &'a str>;

#[derive(Debug, Clone)]
pub struct Param {
    pub code: String,
    pub group: String,
    pub name: String,
    pub description: String,
    pub unit: String,
    pub default: String,
    pub range_text: String,
    pub effective: String,
    pub address: u16,
    pub signed: bool,
    pub decimals: u8,
    /// Limits in raw register units.
    pub min: i32,
    pub max: i32,
    /// JMC marks factory and motor data with a level above 0.
    pub authority: u32,
    pub read_only: bool,
    /// The drive has no such parameter (`Keep` in JMC's files). A real drive
    /// answers with the register number instead, 312 for P03-12.
    pub unused: bool,
    pub shutdown_setting: bool,
    /// Named choices: raw value and label.
    pub options: Vec<(i32, String)>,
    /// Value in the file. `None` if it does not fit the register.
    pub file_value: Option<i32>,
    value_range: Option<Range<usize>>,
}

impl Param {
    pub fn format(&self, raw: i32) -> String {
        format_scaled(raw, self.decimals)
    }

    /// Parses user input and checks it against the limits.
    pub fn parse_checked(&self, text: &str) -> Result<i32, String> {
        let raw = parse_scaled(text, self.decimals)?;
        if !self.within_limits(raw) {
            return Err(format!(
                "{} must be between {} and {}",
                self.code,
                self.format(self.min),
                self.format(self.max)
            ));
        }
        self.encode(raw)?;
        Ok(raw)
    }

    pub fn within_limits(&self, raw: i32) -> bool {
        (self.min..=self.max).contains(&raw)
    }

    pub fn decode(&self, word: u16) -> i32 {
        if self.signed {
            i32::from(word as i16)
        } else {
            i32::from(word)
        }
    }

    pub fn encode(&self, raw: i32) -> Result<u16, String> {
        let word = if self.signed {
            i16::try_from(raw).ok().map(|v| v as u16)
        } else {
            u16::try_from(raw).ok()
        };
        word.ok_or_else(|| format!("{}: {raw} does not fit the register", self.code))
    }
}

pub fn format_scaled(raw: i32, decimals: u8) -> String {
    if decimals == 0 {
        return raw.to_string();
    }
    let div = 10u32.pow(u32::from(decimals));
    let abs = raw.unsigned_abs();
    let sign = if raw < 0 { "-" } else { "" };
    format!(
        "{sign}{}.{:0w$}",
        abs / div,
        abs % div,
        w = usize::from(decimals)
    )
}

/// Exact decimal parsing. Digits the register cannot hold are an error.
pub fn parse_scaled(text: &str, decimals: u8) -> Result<i32, String> {
    let bad = || format!("\"{}\" is not a number", text.trim());
    let t = text.trim().replace(',', ".");
    let (neg, digits) = match t.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, t.as_str()),
    };
    let (int, frac) = digits.split_once('.').unwrap_or((digits, ""));
    let all_digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if (int.is_empty() && frac.is_empty()) || !all_digits(int) || !all_digits(frac) {
        return Err(bad());
    }
    let places = usize::from(decimals);
    if frac.len() > places && frac[places..].bytes().any(|b| b != b'0') {
        return Err(format!("only {decimals} decimal place(s) possible"));
    }
    let kept = &frac[..frac.len().min(places)];
    let joined = format!("0{int}{kept}{}", "0".repeat(places - kept.len()));
    let v: i32 = joined.parse().map_err(|_| bad())?;
    Ok(if neg { -v } else { v })
}

/// A parameter file. The original text is kept, so saving changes values only.
#[derive(Debug, Clone)]
pub struct ParamFile {
    pub machine: String,
    pub version: Option<String>,
    pub params: Vec<Param>,
    /// Entries that lack an address, limits or scaling and are left out.
    pub skipped: usize,
    text: String,
}

fn pick<'a>(f: &Fields<'a>, names: &[&str]) -> Option<&'a str> {
    names.iter().find_map(|n| f.get(*n).copied())
}

fn is_true(s: Option<&str>) -> bool {
    s.is_some_and(|s| s.eq_ignore_ascii_case("true"))
}

fn parse_addr(s: &str) -> Option<u16> {
    let hex = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X"))?;
    u16::from_str_radix(hex, 16).ok()
}

/// Lower case, without the trailing underscores some files have.
fn plain_name(node: roxmltree::Node) -> String {
    node.tag_name()
        .name()
        .trim_end_matches('_')
        .to_ascii_lowercase()
}

fn fields<'a>(node: roxmltree::Node<'a, 'a>) -> Fields<'a> {
    node.children()
        .filter(|c| c.is_element())
        .map(|c| (plain_name(c), c.text().unwrap_or("").trim()))
        .collect()
}

impl ParamFile {
    pub fn load(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        Self::parse(text).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// Loads a drive definition as the base for new files. JMC's program adds
    /// the version when it exports from a 513 drive, so this does the same.
    pub fn load_template(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let text = text.replacen(
            "<SystemConfig Machine=\"513\">",
            "<SystemConfig Machine=\"513\" ParamVersion=\"V6\">",
            1,
        );
        Self::parse(text).map_err(|e| format!("{}: {e}", path.display()))
    }

    pub fn parse(text: String) -> Result<Self, String> {
        let doc = roxmltree::Document::parse(&text).map_err(|e| e.to_string())?;
        let root = doc.root_element();
        if !matches!(root.tag_name().name(), "SystemConfig" | "ParameterConfig") {
            return Err("not a JMC parameter file".into());
        }
        let machine = root.attribute("Machine").unwrap_or("").to_owned();
        let version = root.attribute("ParamVersion").map(str::to_owned);
        let mut params = Vec::new();
        let mut skipped = 0;
        for group in root.children().filter(|n| n.is_element()) {
            for node in group.children().filter(|n| n.is_element()) {
                match read_param(group.tag_name().name(), node) {
                    Some(p) => params.push(p),
                    None => skipped += 1,
                }
            }
        }
        if params.is_empty() {
            return Err("no usable parameters found".into());
        }
        Ok(Self {
            machine,
            version,
            params,
            skipped,
            text,
        })
    }

    /// The file text with the given raw values, indexed like `params`.
    pub fn with_values(&self, values: &[Option<i32>]) -> String {
        // JMC's program follows the decimal sign of the Windows language.
        let comma = self.params.iter().any(|p| {
            let range = p.value_range.clone();
            range.is_some_and(|r| self.text[r].contains(','))
        });
        let mut edits: Vec<(Range<usize>, String)> = self
            .params
            .iter()
            .zip(values)
            .filter_map(|(p, v)| {
                let text = p.format((*v)?);
                let text = if comma { text.replace('.', ",") } else { text };
                Some((p.value_range.clone()?, text))
            })
            .collect();
        edits.sort_by_key(|(r, _)| r.start);
        let mut out = String::with_capacity(self.text.len() + 64);
        let mut pos = 0;
        for (range, value) in edits {
            out.push_str(&self.text[pos..range.start]);
            out.push_str(&value);
            pos = range.end;
        }
        out.push_str(&self.text[pos..]);
        out
    }
}

/// Text to show. JMC mixes Chinese full-width punctuation into English texts,
/// which needs a Chinese font. Files are saved with their original text.
fn readable(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '，' | '、' => {
                out.push(',');
                if chars.peek().is_some_and(|n| !n.is_whitespace()) {
                    out.push(' ');
                }
            }
            '。' => out.push('.'),
            '\u{3000}' => out.push(' '),
            // The full-width copy of ASCII.
            '\u{ff01}'..='\u{ff5e}' => {
                out.push(char::from_u32(c as u32 - 0xfee0).unwrap_or(c));
            }
            _ => out.push(c),
        }
    }
    out
}

fn read_param(group: &str, node: roxmltree::Node) -> Option<Param> {
    let f = fields(node);
    let address = parse_addr(pick(&f, &["address", "communication_address"])?)?;
    // Values over two registers and bit fields inside one are not supported.
    if f.get("registernum").is_some_and(|n| *n != "1")
        || is_true(f.get("isregisterbitsplace").copied())
        || is_true(f.get("hexshow").copied())
    {
        return None;
    }
    let decimals: u8 = pick(
        &f,
        &[
            "demical_place",
            "decimal_place",
            "decimal_places",
            "decimal",
        ],
    )?
    .parse()
    .ok()?;
    if decimals > 4 {
        return None;
    }
    let min = parse_scaled(
        pick(&f, &["minimum", "minimum_value", "min_value"])?,
        decimals,
    )
    .ok()?;
    let max = parse_scaled(
        pick(&f, &["maximum", "maximum_value", "max_value"])?,
        decimals,
    )
    .ok()?;
    let value_node = node
        .children()
        .find(|c| ["current_value", "setting", "set"].contains(&plain_name(*c).as_str()))?;
    let effective = match pick(&f, &["effective_time"]).unwrap_or("") {
        "只读" => "Read only".to_owned(),
        other => readable(other),
    };
    let read_only = effective.to_lowercase().contains("read only");
    let options = match (f.get("selectvalueitem"), f.get("selectdescriptionitem")) {
        (Some(v), Some(d)) if v.contains('#') && v.split('#').count() == d.split('#').count() => v
            .split('#')
            .zip(d.split('#'))
            .filter_map(|(v, d)| Some((parse_scaled(v, decimals).ok()?, readable(d.trim()))))
            .collect(),
        _ => Vec::new(),
    };
    let name = readable(pick(&f, &["name"]).unwrap_or(""));
    let unused = is_true(f.get("keep").copied())
        || matches!(
            name.trim().to_lowercase().as_str(),
            "keep" | "reserve" | "reserved"
        );
    Some(Param {
        code: pick(&f, &["code", "parameter_code", "pn"])
            .unwrap_or(node.tag_name().name())
            .to_owned(),
        group: group.replace('_', " "),
        name,
        unused,
        description: pick(&f, &["description", "descritpion", "instruction"])
            .filter(|d| *d != "---")
            .map_or(String::new(), readable),
        unit: f
            .get("unit")
            .filter(|u| **u != "---")
            .map_or(String::new(), |u| readable(u)),
        default: pick(
            &f,
            &[
                "initialize",
                "factory_setting",
                "factory_set",
                "default_setting",
            ],
        )
        .unwrap_or("")
        .to_owned(),
        range_text: pick(&f, &["setting_range", "set_range"]).map_or(String::new(), readable),
        effective,
        address,
        signed: is_true(f.get("symbol").copied()) || min < 0,
        decimals,
        min,
        max,
        // An unreadable level is treated as protected.
        authority: pick(&f, &["authority", "permission", "right"])
            .and_then(|a| a.parse().ok())
            .unwrap_or(99),
        read_only,
        shutdown_setting: is_true(pick(
            &f,
            &[
                "shutdown_setting",
                "stop_setting",
                "shutdown_set",
                "downtime_setting",
            ],
        )),
        options,
        file_value: parse_scaled(value_node.text().unwrap_or(""), decimals).ok(),
        value_range: value_node
            .children()
            .find(|c| c.is_text())
            .map(|t| t.range()),
    })
}

/// One live value.
#[derive(Debug, Clone, PartialEq)]
pub struct Channel {
    pub code: String,
    pub name: String,
    pub unit: String,
    /// JMC's description.
    pub about: String,
    pub address: u16,
    pub wide: bool,
    pub signed: bool,
    pub decimals: u8,
}

/// Units as usual. JMC's "0.1°" and "0.01V" are already covered by the decimals.
fn clean_unit(unit: &str) -> &str {
    match unit {
        "％" => "%",
        "0.1°" => "°",
        "0.01V" => "V",
        "KHz" => "kHz",
        "Second" => "s",
        "centigrade" => "°C",
        "Number of pulses" => "pulses",
        "binary system" => "binary",
        "---" | "0-0xFFFF" => "",
        other => other,
    }
}

impl Channel {
    /// "d08" of "d08.F.SP", as on the drive's display.
    pub fn number(&self) -> &str {
        self.code.split('.').next().unwrap_or("")
    }

    /// Value with its unit; inputs and outputs as single bits.
    pub fn show(&self, value: f64) -> String {
        if self.unit == "binary" {
            return format!("{:08b}", value as u32);
        }
        let text = format!("{value:.*} {}", usize::from(self.decimals), self.unit);
        text.trim_end().to_owned()
    }

    pub fn words(&self) -> u16 {
        if self.wide { 2 } else { 1 }
    }

    /// 32-bit values arrive high word first.
    pub fn decode(&self, words: &[u16]) -> f64 {
        let raw = match (self.wide, self.signed) {
            (true, signed) => {
                let v = (u32::from(words[0]) << 16) | u32::from(words[1]);
                if signed {
                    f64::from(v as i32)
                } else {
                    f64::from(v)
                }
            }
            (false, true) => f64::from(words[0] as i16),
            (false, false) => f64::from(words[0]),
        };
        raw / 10f64.powi(i32::from(self.decimals))
    }
}

pub fn load_channels(path: &Path) -> Result<Vec<Channel>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let doc = roxmltree::Document::parse(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(doc
        .root_element()
        .descendants()
        .filter_map(|n| {
            let f = fields(n);
            Some(Channel {
                code: f.get("display_serial_number")?.to_string(),
                name: readable(f.get("show_items")?),
                unit: clean_unit(f.get("unit").unwrap_or(&"")).to_owned(),
                about: readable(f.get("description").unwrap_or(&"")),
                address: parse_addr(f.get("correspondence_address")?)?,
                wide: is_true(f.get("high_16-bit_byte").copied()),
                signed: is_true(f.get("symbol").copied()),
                decimals: f
                    .get("decimal_places")
                    .and_then(|d| d.parse().ok())
                    .filter(|d| *d <= 4)?,
            })
        })
        .collect())
}

#[derive(Debug, Clone)]
pub struct Alarm {
    pub code: String,
    pub title: String,
    pub reason: String,
    pub check: String,
    pub remedy: String,
}

pub fn load_alarms(path: &Path) -> Result<Vec<Alarm>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let doc = roxmltree::Document::parse(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(doc
        .root_element()
        .descendants()
        .filter_map(|n| {
            let f = fields(n);
            let get = |k: &str| readable(f.get(k).unwrap_or(&""));
            Some(Alarm {
                code: f.get("alarm_code")?.to_string(),
                title: get("alarm_content"),
                reason: get("alarm_reason"),
                check: get("fault_alarm_checking"),
                remedy: get("disposal_measures"),
            })
        })
        .collect())
}

/// One selectable drive type in the vendor folder.
#[derive(Debug, Clone, PartialEq)]
pub struct FastSignal {
    pub id: u8,
    pub name: String,
    pub unit: String,
    /// Shown value = raw value x factor.
    pub factor: f64,
    /// Needs one of the two 32 bit slots.
    pub wide: bool,
}

/// Signals of the scope inside the drive.
pub fn load_fast_signals(path: &Path) -> Result<Vec<FastSignal>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let doc = roxmltree::Document::parse(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(doc
        .root_element()
        .descendants()
        .filter_map(|n| {
            let f = fields(n);
            let name = f.get("parametername")?;
            let name = name.split_once('.').map_or(*name, |(_, n)| n).trim();
            // The unit is part of the name: "Speed feedback(rpm)".
            let (name, unit) = match name.strip_suffix(')').and_then(|n| n.rsplit_once('(')) {
                Some((n, u)) => (n.trim(), u),
                None => (name, ""),
            };
            let signal = FastSignal {
                id: f.get("address")?.parse().ok()?,
                name: readable(name),
                unit: readable(unit),
                factor: f.get("dimension")?.trim_start_matches('*').parse().ok()?,
                wide: *f.get("bytesize")? == "32",
            };
            (!name.starts_with("Reserve")).then_some(signal)
        })
        .collect())
}

/// Alarm codes by register and bit. JMC's `Register25` is register 2025.
pub fn load_alarm_bits(path: &Path) -> Result<HashMap<(u16, u8), String>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let doc = roxmltree::Document::parse(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    let number = |n: roxmltree::Node, prefix| -> Option<u16> {
        n.tag_name().name().strip_prefix(prefix)?.parse().ok()
    };
    Ok(doc
        .descendants()
        .filter_map(|n| {
            let register = 2000 + number(n.parent()?, "Register")?;
            let code = n.text()?.trim();
            // JMC calls unused bits "Kp" and a number.
            code.starts_with("AL.")
                .then_some(((register, number(n, "bit")? as u8), code.to_owned()))
        })
        .collect())
}

#[derive(Debug, Clone)]
pub struct DriveType {
    pub label: String,
    pub params: PathBuf,
    pub monitor: PathBuf,
    pub fast: PathBuf,
    pub alarms: PathBuf,
    /// Which bit of which register stands for which alarm.
    pub alarm_bits: PathBuf,
}

/// Lists the English drive definitions below the vendor's `File` folder.
pub fn list_drive_types(file_dir: &Path) -> Vec<DriveType> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(file_dir).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(id) = name.strip_prefix('_') else {
            continue;
        };
        let dir = entry.path().join("English");
        for f in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let file = f.file_name().to_string_lossy().into_owned();
            let Some(label) = file
                .strip_prefix("ParameterConfig_")
                .and_then(|s| s.strip_suffix("_English.xml"))
            else {
                continue;
            };
            out.push(DriveType {
                label: label.replace('_', " "),
                params: f.path(),
                monitor: dir.join(format!("MonitorConfig_{id}_English.xml")),
                fast: dir.join(format!("ScopeConfig_{id}_English.xml")),
                alarms: dir.join(format!("WarnInformation_{id}_English.xml")),
                alarm_bits: dir.join(format!("WarnConfig_{id}_English.xml")),
            });
        }
    }
    out.sort_by(|a, b| a.label.cmp(&b.label));
    out
}

/// Accepts the `File` folder itself, the program folder, or one of its parents.
pub fn find_file_dir(start: &Path) -> Option<PathBuf> {
    fn search(dir: &Path, depth: u32) -> Option<PathBuf> {
        if dir.join("_513/English").is_dir() {
            return Some(dir.to_owned());
        }
        if depth == 0 {
            return None;
        }
        let mut subs: Vec<PathBuf> = std::fs::read_dir(dir)
            .ok()?
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .map(|e| e.path())
            .collect();
        subs.sort();
        subs.iter().find_map(|s| search(s, depth - 1))
    }
    search(start, 3)
}

#[cfg(test)]
pub(crate) const SAMPLE: &str = "\u{feff}<?xml version=\"1.0\" encoding=\"UTF-8\"?>\r\n<SystemConfig Machine=\"512\">\r\n  <P02_Gain>\r\n    <P02-03>\r\n      <Code>P02-03</Code>\r\n      <Name>Speed feedforward gain</Name>\r\n      <Current_Value>30.0</Current_Value>\r\n      <Address>0x00CB</Address>\r\n      <Minimum>0</Minimum>\r\n      <Maximum>100.0</Maximum>\r\n      <Symbol>FALSE</Symbol>\r\n      <Demical_Place>1</Demical_Place>\r\n      <Authority>0</Authority>\r\n      <Effective_time>Effective Immediately</Effective_time>\r\n      <RegisterNum>1</RegisterNum>\r\n    </P02-03>\r\n    <P04-02>\r\n      <Code>P04-02</Code>\r\n      <Current_Value>-5</Current_Value>\r\n      <Address>0x0192</Address>\r\n      <Minimum>-6000</Minimum>\r\n      <Maximum>6000</Maximum>\r\n      <Demical_Place>0</Demical_Place>\r\n      <Authority>0</Authority>\r\n      <Effective_time>read only</Effective_time>\r\n      <SelectDescriptionItem>0:Off#1:On</SelectDescriptionItem>\r\n      <SelectValueItem>0#1</SelectValueItem>\r\n    </P04-02>\r\n    <Broken><Code>X</Code></Broken>\r\n  </P02_Gain>\r\n</SystemConfig>";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn punctuation_needs_no_chinese_font() {
        assert_eq!(readable("Load（％）：１，2、 3。"), "Load(%):1, 2, 3.");
        assert_eq!(readable("0.1° m² — ’ 设定"), "0.1° m² — ’ 设定");
    }

    #[test]
    fn scaled_numbers() {
        assert_eq!(parse_scaled("30.0", 1), Ok(300));
        assert_eq!(parse_scaled("99,9", 1), Ok(999));
        assert_eq!(parse_scaled("-0.05", 2), Ok(-5));
        assert_eq!(parse_scaled("1.500", 1), Ok(15));
        assert!(parse_scaled("1.55", 1).is_err());
        for bad in ["", "-", ".", "1e3", "a", "1.2.3", "99999999999"] {
            assert!(parse_scaled(bad, 1).is_err(), "{bad}");
        }
        assert_eq!(format_scaled(-5, 2), "-0.05");
        assert_eq!(format_scaled(300, 1), "30.0");
    }

    #[test]
    fn parses_and_saves_without_other_changes() {
        let f = ParamFile::parse(SAMPLE.into()).unwrap();
        assert_eq!((f.params.len(), f.skipped), (2, 1));
        let (a, b) = (&f.params[0], &f.params[1]);
        assert_eq!(
            (a.address, a.file_value, a.max, a.signed),
            (0xCB, Some(300), 1000, false)
        );
        assert_eq!(
            (b.signed, b.read_only, b.file_value),
            (true, true, Some(-5))
        );
        assert_eq!(b.options, vec![(0, "0:Off".into()), (1, "1:On".into())]);
        assert_eq!(b.decode(b.encode(-5).unwrap()), -5);
        assert!(a.parse_checked("100.1").is_err());
        assert_eq!(f.with_values(&[Some(300), Some(-5)]), SAMPLE);
        assert_eq!(f.with_values(&[None, None]), SAMPLE);
        assert_eq!(
            f.with_values(&[Some(999), None]),
            SAMPLE.replace(">30.0<", ">99.9<")
        );
        // A file with decimal commas keeps them.
        let german = SAMPLE.replace(">30.0<", ">30,0<");
        let f = ParamFile::parse(german.clone()).unwrap();
        assert_eq!(f.params[0].file_value, Some(300));
        assert_eq!(f.with_values(&[Some(300), Some(-5)]), german);
        assert_eq!(
            f.with_values(&[Some(999), None]),
            SAMPLE.replace(">30.0<", ">99,9<")
        );
    }

    #[test]
    fn wide_channel_is_high_word_first() {
        let c = Channel {
            code: String::new(),
            name: String::new(),
            about: String::new(),
            unit: String::new(),
            address: 0,
            wide: true,
            signed: true,
            decimals: 0,
        };
        assert_eq!(c.decode(&[0xFFFF, 0xFFFE]), -2.0);
        assert_eq!(c.decode(&[1, 2]), 65538.0);
    }
}
