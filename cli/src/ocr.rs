// Host-side Tesseract TSV parsing.
pub(crate) fn parse_tesseract_tsv(
    tsv: &str,
    img_w: u32,
    img_h: u32,
    screen_w: u32,
    screen_h: u32,
) -> Vec<String> {
    let sx = if img_w > 0 {
        screen_w as f64 / img_w as f64
    } else {
        1.0
    };
    let sy = if img_h > 0 {
        screen_h as f64 / img_h as f64
    } else {
        1.0
    };
    let mut out = Vec::new();
    let mut idx = 1usize;
    for line in tsv.lines().skip(1) {
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() < 12 {
            continue;
        }
        let conf: f64 = cols[10].trim().parse().unwrap_or(-1.0);
        let text = cols[11].trim();
        if conf < 40.0 || text.is_empty() {
            continue;
        }
        let left: f64 = cols[6].trim().parse().unwrap_or(0.0);
        let top: f64 = cols[7].trim().parse().unwrap_or(0.0);
        let width: f64 = cols[8].trim().parse().unwrap_or(0.0);
        let height: f64 = cols[9].trim().parse().unwrap_or(0.0);
        let cx = ((left + width / 2.0) * sx).round() as u32;
        let cy = ((top + height / 2.0) * sy).round() as u32;
        out.push(format!(
            "[OCR #{idx}] '{}' @{cx},{cy}",
            text.replace('\'', "")
        ));
        idx += 1;
    }
    out
}
