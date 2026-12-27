// SPDX-FileCopyrightText: 2026 Robin Petereit
// SPDX-License-Identifier: Apache-2.0

//! Checks against JMC's own files. Skipped if the vendor program is not there.
use ihsv_drive_tool::model::*;
use std::path::Path;

#[test]
fn vendor_files_load() {
    let Some(dir) = ihsv_drive_tool::download::available() else {
        eprintln!("vendor files not found, skipped");
        return;
    };
    let types = list_drive_types(&dir);
    let v6 = types.iter().find(|t| t.label == "513 V6").expect("513 V6");
    let f = ParamFile::load_template(&v6.params).unwrap();
    assert_eq!((f.params.len(), f.skipped), (483, 0));
    let odd: Vec<_> = f
        .params
        .iter()
        .filter(|p| p.file_value.is_none_or(|v| p.encode(v).is_err()))
        .map(|p| &p.code)
        .collect();
    assert!(odd.is_empty(), "{odd:?}");
    assert_eq!(load_channels(&v6.monitor).unwrap().len(), 29);
    assert_eq!(load_alarms(&v6.alarms).unwrap().len(), 83);
    // The CI has only some of the files.
    if v6.alarm_bits.is_file() {
        let bits = load_alarm_bits(&v6.alarm_bits).unwrap();
        assert_eq!(bits[&(2025, 0)], "AL.053");
        assert_eq!(bits[&(2027, 11)], "AL.420");
        assert!(!bits.contains_key(&(2025, 14)));
    }
    // The texts of the main drive can be drawn without a Chinese font.
    let mut texts = Vec::new();
    for p in &f.params {
        texts.extend([
            &p.name,
            &p.description,
            &p.unit,
            &p.effective,
            &p.range_text,
        ]);
        texts.extend(p.options.iter().map(|o| &o.1));
    }
    let channels = load_channels(&v6.monitor).unwrap();
    texts.extend(channels.iter().flat_map(|c| [&c.name, &c.unit, &c.about]));
    let alarms = load_alarms(&v6.alarms).unwrap();
    let parts = |a: &'_ Alarm| [&a.title, &a.reason, &a.check, &a.remedy].map(String::clone);
    let alarms: Vec<_> = alarms.iter().flat_map(parts).collect();
    texts.extend(&alarms);
    let odd = |t: &&&String| t.chars().any(|c| c >= '\u{2e80}');
    let odd: Vec<_> = texts.iter().filter(odd).collect();
    assert!(odd.is_empty(), "{odd:?}");
    for t in &types {
        match ParamFile::load(&t.params) {
            Ok(f) => println!(
                "{:14} {:4} usable, {:4} skipped",
                t.label,
                f.params.len(),
                f.skipped
            ),
            Err(e) => println!("{:14} {}", t.label, e.rsplit(": ").next().unwrap()),
        }
    }
    let mut all_same = true;
    // Real exports, given as a colon separated list.
    for path in std::env::var("JMC_EXPORTS")
        .unwrap_or_default()
        .split(':')
        .filter(|s| !s.is_empty())
    {
        let e = ParamFile::load(Path::new(path)).unwrap();
        let values: Vec<_> = e.params.iter().map(|p| p.file_value).collect();
        let odd: Vec<_> = e
            .params
            .iter()
            .filter(|p| p.file_value.is_none_or(|v| p.encode(v).is_err()))
            .map(|p| &p.code)
            .collect();
        let original = std::fs::read_to_string(path).unwrap();
        if !original.contains("<SystemConfig") {
            // An older layout, which only fits into itself.
            let saved = ParamFile::parse(e.with_values(&values)).unwrap();
            let again: Vec<_> = saved.params.iter().map(|p| p.file_value).collect();
            let same = values == again && e.with_values(&vec![None; values.len()]) == original;
            println!("{path}: older layout, same content: {same}, odd values: {odd:?}");
            all_same &= same && odd.is_empty();
            continue;
        }
        let saved = f.with_values(&values);
        // JMC writes a few numbers shorter, such as 0.8 instead of 0.80.
        let number = |l: &str| -> Option<f64> {
            l.trim()
                .strip_prefix("<Current_Value>")?
                .strip_suffix("</Current_Value>")?
                .parse()
                .ok()
        };
        let pairs = || saved.lines().zip(original.lines()).filter(|(a, b)| a != b);
        let same = saved.lines().count() == original.lines().count()
            && pairs().all(|(a, b)| number(a).is_some() && number(a) == number(b));
        println!(
            "{path}: same content: {same}, {} numbers styled differently, odd values: {odd:?}",
            pairs().count()
        );
        all_same &= same && odd.is_empty();
    }
    assert!(all_same, "saved files differ from JMC exports");
}
