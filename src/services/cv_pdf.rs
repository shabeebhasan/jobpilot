//! The one-page CV as a PDF, laid out the way the reportlab version did (`cv_tailor.render`): an A4
//! frame with 6 pt padding, paragraphs broken greedily with 5% space shrinkage, attached spaces
//! overlapping, Helvetica and Helvetica-Bold from the standard 14 fonts (nothing embedded, no images).
//! The weakest project is dropped until the CV fits on one page or two projects are left.

use std::{fmt::Write as _, path::Path};

use crate::services::{
    cv_tailor::Project,
    helvetica_widths::{HELVETICA, HELVETICA_BOLD},
};

const PAGE_W: f64 = 595.275_590_551_181_2;
const PAGE_H: f64 = 841.889_763_779_527_7;
const MARGIN_L: f64 = 40.0;
const MARGIN_R: f64 = 40.0;
const MARGIN_T: f64 = 32.0;
const MARGIN_B: f64 = 30.0;
const PAD: f64 = 6.0;
const FUZZ: f64 = 1e-6;
const SHRINK: f64 = 0.05;

#[derive(Clone, Copy)]
struct Style {
    size: f64,
    leading: f64,
    before: f64,
    after: f64,
    color: (u8, u8, u8),
    bold: bool,
}

const BLACK: (u8, u8, u8) = (0, 0, 0);
const NAME: Style = Style { size: 20.0, leading: 23.0, before: 0.0, after: 3.0, color: (0x14, 0x2e, 0x47), bold: true };
const ROLE: Style = Style { size: 12.0, leading: 15.0, before: 0.0, after: 4.0, color: BLACK, bold: true };
const META: Style = Style { size: 8.6, leading: 12.0, before: 0.0, after: 7.0, color: (0x42, 0x55, 0x6b), bold: false };
const BODY: Style = Style { size: 9.2, leading: 12.5, before: 0.0, after: 5.0, color: BLACK, bold: false };
const HEAD: Style = Style { size: 10.0, leading: 13.0, before: 9.0, after: 5.0, color: (0x17, 0x5e, 0x6a), bold: true };
const ITEM: Style = Style { size: 9.0, leading: 12.0, before: 0.0, after: 5.0, color: BLACK, bold: false };
const LINK: (u8, u8, u8) = (0x17, 0x5e, 0x6a);

/// A run of text with one look; `None` text is a forced line break.
#[derive(Clone)]
struct Span {
    text: Option<String>,
    bold: bool,
    color: Option<(u8, u8, u8)>,
    link: Option<String>,
}

fn t(s: &str) -> Span {
    Span { text: Some(s.into()), bold: false, color: None, link: None }
}
fn b(s: &str) -> Span {
    Span { text: Some(s.into()), bold: true, color: None, link: None }
}
fn link(s: &str, href: &str, color: Option<(u8, u8, u8)>) -> Span {
    Span { text: Some(s.into()), bold: false, color, link: Some(href.into()) }
}
fn br() -> Span {
    Span { text: None, bold: false, color: None, link: None }
}

/// `_safe` without the escaping: the dashes and the curly apostrophe become plain ASCII.
fn safe(s: &str) -> String {
    s.replace(['–', '—'], "-").replace('’', "'")
}

/// The WinAnsi (cp1252) byte for a character; '?' when it has none.
fn win_ansi(c: char) -> u8 {
    const HIGH: [(char, u8); 27] = [
        ('€', 0x80), ('‚', 0x82), ('ƒ', 0x83), ('„', 0x84), ('…', 0x85), ('†', 0x86), ('‡', 0x87), ('ˆ', 0x88), ('‰', 0x89),
        ('Š', 0x8a), ('‹', 0x8b), ('Œ', 0x8c), ('Ž', 0x8e), ('‘', 0x91), ('’', 0x92), ('“', 0x93), ('”', 0x94), ('•', 0x95),
        ('–', 0x96), ('—', 0x97), ('˜', 0x98), ('™', 0x99), ('š', 0x9a), ('›', 0x9b), ('œ', 0x9c), ('ž', 0x9e), ('Ÿ', 0x9f),
    ];
    match c as u32 {
        0..=0x7f | 0xa0..=0xff => c as u8,
        _ => HIGH.iter().find(|(h, _)| *h == c).map_or(b'?', |(_, code)| *code),
    }
}

fn width(s: &str, bold: bool, size: f64) -> f64 {
    let table = if bold { &HELVETICA_BOLD } else { &HELVETICA };
    s.chars().map(|c| f64::from(table[win_ansi(c) as usize])).sum::<f64>() * size / 1000.0
}

/// One piece of a word: text in one span's look.
#[derive(Clone)]
struct Piece {
    text: String,
    span: usize,
}

enum Token {
    Word { pieces: Vec<Piece>, width: f64, space_after: bool, last_bold: bool },
    Break,
}

/// Words across span boundaries, whitespace collapsed as reportlab's parser does.
fn tokens(spans: &[Span], size: f64, base_bold: bool) -> Vec<Token> {
    let mut out = Vec::new();
    let mut cur: Vec<Piece> = Vec::new();
    let flush = |cur: &mut Vec<Piece>, out: &mut Vec<Token>, space_after: bool| {
        if cur.is_empty() {
            return;
        }
        let w = cur.iter().map(|p| width(&p.text, spans[p.span].bold || base_bold, size)).sum();
        let last_bold = spans[cur.last().unwrap().span].bold || base_bold;
        out.push(Token::Word { pieces: std::mem::take(cur), width: w, space_after, last_bold });
    };
    for (i, s) in spans.iter().enumerate() {
        let Some(text) = &s.text else {
            flush(&mut cur, &mut out, false);
            out.push(Token::Break);
            continue;
        };
        for ch in text.chars() {
            if ch.is_whitespace() {
                flush(&mut cur, &mut out, true);
            } else {
                match cur.last_mut() {
                    Some(p) if p.span == i => p.text.push(ch),
                    _ => cur.push(Piece { text: ch.to_string(), span: i }),
                }
            }
        }
    }
    flush(&mut cur, &mut out, false);
    out
}

/// One laid-out line: (x offset, piece) pairs.
type Line = Vec<(f64, Piece)>;

/// A line being filled: pieces with the number of spaces before each, and the natural width.
#[derive(Default)]
struct Open {
    pieces: Vec<(f64, Piece, usize)>,
    width: f64,
    spaces: usize,
}

impl Open {
    /// Closes the line. One that runs past the frame (allowed by the shrinkage) gets its spaces
    /// narrowed to fit, as reportlab sets a negative word spacing.
    fn close(self, max_w: f64) -> Line {
        let d = if self.width > max_w && self.spaces > 0 { (self.width - max_w) / self.spaces as f64 } else { 0.0 };
        self.pieces.into_iter().map(|(x, p, k)| (x - d * k as f64, p)).collect()
    }
}

/// Greedy breaking as reportlab's `breakLines`: a word stays on the line while the width fits the
/// frame plus 5% of the line's spaces.
fn break_lines(spans: &[Span], size: f64, base_bold: bool, max_w: f64) -> Vec<Line> {
    let mut lines: Vec<Line> = Vec::new();
    let mut line = Open::default();
    let (mut pending, mut spaces_w, mut n) = (0.0_f64, 0.0_f64, 0usize);
    for tok in tokens(spans, size, base_bold) {
        match tok {
            Token::Break => {
                lines.push(std::mem::take(&mut line).close(max_w));
                (pending, spaces_w, n) = (0.0, 0.0, 0);
            }
            Token::Word { pieces, width: w, space_after, last_bold } => {
                let new = line.width + pending + w;
                let lim = max_w + SHRINK * (pending + spaces_w);
                let start = if new > lim && n > 0 {
                    lines.push(std::mem::take(&mut line).close(max_w));
                    (spaces_w, n) = (0.0, 0);
                    line.width = w;
                    0.0
                } else {
                    if pending > 0.0 {
                        line.spaces += 1;
                    }
                    spaces_w += pending;
                    let x = line.width + pending;
                    line.width = new;
                    x
                };
                let mut x = start;
                for p in pieces {
                    let pw = width(&p.text, spans[p.span].bold || base_bold, size);
                    line.pieces.push((x, p, line.spaces));
                    x += pw;
                }
                n += 1;
                pending = if space_after { width(" ", last_bold, size) } else { 0.0 };
            }
        }
    }
    if !line.pieces.is_empty() || lines.is_empty() {
        lines.push(line.close(max_w));
    }
    lines
}

struct Para {
    style: Style,
    spans: Vec<Span>,
}

/// Paragraphs in groups; a `keep` group moves to the next page whole (KeepTogether).
struct Group {
    keep: bool,
    paras: Vec<Para>,
}

struct Placed<'a> {
    para: &'a Para,
    lines: Vec<Line>,
    /// top of the paragraph box
    top: f64,
}

/// The frame logic of reportlab's `Frame._add` with overlapping attached space.
fn layout(groups: &[Group]) -> Vec<Vec<Placed<'_>>> {
    let avail_w = PAGE_W - MARGIN_L - MARGIN_R - 2.0 * PAD;
    let (top, bottom) = (PAGE_H - MARGIN_T - PAD, MARGIN_B + PAD);
    let mut pages: Vec<Vec<Placed>> = vec![Vec::new()];
    let (mut y, mut at_top, mut prev_after) = (top, true, 0.0_f64);
    for g in groups {
        let laid: Vec<(&Para, Vec<Line>)> = g.paras.iter().map(|p| (p, break_lines(&p.spans, p.style.size, p.style.bold, avail_w))).collect();
        if g.keep && !at_top {
            let mut h = 0.0;
            let mut prev: Option<f64> = None;
            for (p, lines) in &laid {
                if let Some(a) = prev {
                    h += a.max(p.style.before);
                }
                h += lines.len() as f64 * p.style.leading;
                prev = Some(p.style.after);
            }
            let s = (laid[0].0.style.before - prev_after).max(0.0);
            if h > y - bottom - s {
                pages.push(Vec::new());
                (y, at_top, prev_after) = (top, true, 0.0);
            }
        }
        for (p, lines) in laid {
            let h = lines.len() as f64 * p.style.leading;
            let mut s = if at_top { 0.0 } else { (p.style.before - prev_after).max(0.0) };
            if y - s - h < bottom - FUZZ && !at_top {
                pages.push(Vec::new());
                (y, s) = (top, 0.0); // a fresh frame: no space above the first paragraph
            }
            let box_top = y - s;
            y -= s + h;
            pages.last_mut().unwrap().push(Placed { para: p, lines, top: box_top });
            y -= p.style.after;
            prev_after = p.style.after;
            at_top = false;
        }
    }
    pages
}

fn pdf_text(s: &str) -> String {
    let mut out = String::from("(");
    for c in s.chars() {
        match win_ansi(c) {
            b'(' => out.push_str("\\("),
            b')' => out.push_str("\\)"),
            b'\\' => out.push_str("\\\\"),
            byte @ 0x20..=0x7e => out.push(byte as char),
            byte => {
                let _ = write!(out, "\\{byte:03o}");
            }
        }
    }
    out.push(')');
    out
}

/// A PDF text string for the Info dictionary: PDFDocEncoding when ASCII, else UTF-16BE.
fn info_string(s: &str) -> String {
    if s.is_ascii() {
        pdf_text(s)
    } else {
        let mut hex = String::from("<FEFF");
        for u in s.encode_utf16() {
            let _ = write!(hex, "{u:04X}");
        }
        hex + ">"
    }
}

fn rgb((r, g, b): (u8, u8, u8)) -> String {
    format!("{:.4} {:.4} {:.4} rg", f64::from(r) / 255.0, f64::from(g) / 255.0, f64::from(b) / 255.0)
}

/// Writes the pages and returns the plain text that was drawn.
fn write_pdf(path: &Path, pages: &[Vec<Placed>], title: &str) -> Result<String, String> {
    let x0 = MARGIN_L + PAD;
    let mut objects: Vec<String> = Vec::new(); // object n is objects[n - 1]
    let mut text_out = String::new();
    // 1 catalog, 2 pages, 3 Helvetica, 4 Helvetica-Bold, 5 info, then per page: page, content, annots
    objects.push("<< /Type /Catalog /Pages 2 0 R >>".into());
    objects.push(String::new());
    objects.push("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".into());
    objects.push("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold /Encoding /WinAnsiEncoding >>".into());
    objects.push(format!("<< /Title {} /Author (Shabeeb Hasan) /Creator (jobpilot) /Producer (jobpilot) >>", info_string(title)));
    let mut kids = Vec::new();
    for page in pages {
        let mut content = String::new();
        let mut annots = Vec::new();
        for placed in page {
            let st = placed.para.style;
            let spans = &placed.para.spans;
            for (i, line) in placed.lines.iter().enumerate() {
                let base = placed.top - st.size - i as f64 * st.leading;
                for (x, piece) in line {
                    let sp = &spans[piece.span];
                    let bold = sp.bold || st.bold;
                    let color = sp.color.unwrap_or(st.color);
                    let _ = writeln!(
                        content,
                        "BT /F{} {} Tf {} {:.4} {:.4} Td {} Tj ET",
                        if bold { 2 } else { 1 },
                        st.size,
                        rgb(color),
                        x0 + x,
                        base,
                        pdf_text(&piece.text)
                    );
                    if let Some(href) = &sp.link {
                        let w = width(&piece.text, bold, st.size);
                        annots.push(format!(
                            "<< /Type /Annot /Subtype /Link /Rect [{:.4} {:.4} {:.4} {:.4}] /Border [0 0 0] /A << /S /URI /URI {} >> >>",
                            x0 + x,
                            base - 0.2 * st.size,
                            x0 + x + w,
                            base + st.size,
                            pdf_text(href)
                        ));
                    }
                }
                let words: Vec<String> = line.iter().map(|(_, p)| p.text.clone()).collect();
                text_out.push_str(&words.join(" "));
                text_out.push('\n');
            }
        }
        let page_no = objects.len() + 1;
        let content_no = page_no + 1;
        let first_annot = content_no + 1;
        let annot_refs: Vec<String> = (0..annots.len()).map(|i| format!("{} 0 R", first_annot + i)).collect();
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {PAGE_W:.4} {PAGE_H:.4}] /Resources << /Font << /F1 3 0 R /F2 4 0 R >> >> /Contents {content_no} 0 R /Annots [{}] >>",
            annot_refs.join(" ")
        ));
        objects.push(format!("<< /Length {} >>\nstream\n{content}endstream", content.len()));
        objects.extend(annots);
        kids.push(format!("{page_no} 0 R"));
    }
    objects[1] = format!("<< /Type /Pages /Kids [{}] /Count {} >>", kids.join(" "), pages.len());
    let mut out = String::from("%PDF-1.4\n");
    let mut offsets = Vec::new();
    for (i, o) in objects.iter().enumerate() {
        offsets.push(out.len());
        let _ = write!(out, "{} 0 obj\n{o}\nendobj\n", i + 1);
    }
    let xref = out.len();
    let _ = write!(out, "xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1);
    for off in offsets {
        let _ = writeln!(out, "{off:010} 00000 n ");
    }
    let _ = write!(out, "trailer\n<< /Size {} /Root 1 0 R /Info 5 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1);
    std::fs::write(path, out.as_bytes()).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(text_out)
}

/// "Karachi, Pakistan (UTC+5) | Remote | <email> | <phone>"; email and phone come from CV_EMAIL and CV_PHONE.
fn contact_line() -> String {
    let mut parts = vec!["Karachi, Pakistan (UTC+5)".to_string(), "Remote".into()];
    parts.extend(["CV_EMAIL", "CV_PHONE"].map(crate::config::Config::private).into_iter().filter(|v| !v.is_empty()));
    parts.join(" | ")
}

/// Public code for a project page, shown next to "Project evidence". The supaquery page is an NDA
/// client's prototype, so its link is labelled as the Go rewrite, never as the client's code.
fn code_link(url: &str) -> Option<(&'static str, &'static str)> {
    match url {
        "/work/supaquery/" => Some(("Go rewrite on GitHub", "https://github.com/shabeebhasan/supaquery-go")),
        "/work/genflow/" => Some(("Code on GitHub", "https://github.com/shabeebhasan/genflow-go")),
        "/work/applymail/" => Some(("Code on GitHub", "https://github.com/shabeebhasan/applymail-go")),
        _ => None,
    }
}

fn project_url(u: &str) -> String {
    if u.starts_with("https:") { u.to_string() } else { format!("https://shabeeb.baydot.net{u}") }
}

fn story(headline: &str, summary: &str, skills: &[String], projects: &[Project], exp: &[(String, String, String)], education: &str) -> Vec<Group> {
    let one = |style: Style, spans: Vec<Span>| Group { keep: false, paras: vec![Para { style, spans }] };
    let mut g = vec![
        one(NAME, vec![t("Shabeeb Hasan")]),
        one(ROLE, vec![t(&safe(headline))]),
        one(
            META,
            vec![
                t(&contact_line()),
                br(),
                link("Website", "https://shabeeb.baydot.net/", None),
                t(" | "),
                link("GitHub", "https://github.com/shabeebhasan", None),
                t(" | "),
                link("LinkedIn", "https://linkedin.com/in/imshabeeb", None),
            ],
        ),
        one(BODY, vec![t(&safe(summary))]),
        one(HEAD, vec![t("TECHNICAL SKILLS")]),
        one(BODY, vec![t(&safe(&skills.join(" | ")))]),
        one(HEAD, vec![t("SELECTED PROJECTS")]),
    ];
    for p in projects {
        g.push(Group {
            keep: true,
            paras: vec![
                Para { style: ITEM, spans: vec![b(&safe(&p.title)), t(" | "), t(&safe(&p.kind))] },
                Para {
                    style: BODY,
                    spans: {
                        let mut s = vec![t(&safe(&p.text)), t(" "), link("Project evidence", &project_url(&p.url), Some(LINK))];
                        if let Some((label, href)) = code_link(&p.url) {
                            s.extend([t(" | "), link(label, href, Some(LINK))]);
                        }
                        s
                    },
                },
            ],
        });
    }
    g.push(one(HEAD, vec![t("EXPERIENCE")]));
    for (title, dates, body) in exp {
        g.push(Group {
            keep: true,
            paras: vec![
                Para { style: ITEM, spans: vec![b(&safe(title)), t(" | "), t(&safe(dates))] },
                Para { style: BODY, spans: vec![t(&safe(body))] },
            ],
        });
    }
    g.push(one(HEAD, vec![t("EDUCATION")]));
    let mut edu = Vec::new();
    for (i, part) in education.split("<br/>").enumerate() {
        if i > 0 {
            edu.push(br());
        }
        edu.push(t(part));
    }
    g.push(one(BODY, edu));
    g
}

/// Renders the CV; returns the projects kept and the text drawn (for the CV-rules check).
pub fn render(
    path: &Path,
    headline: &str,
    summary: &str,
    skills: &[String],
    projects: &[Project],
    exp: &[(String, String, String)],
    education: &str,
) -> Result<(Vec<Project>, String), String> {
    let mut kept = projects.to_vec();
    loop {
        let groups = story(headline, summary, skills, &kept, exp, education);
        let pages = layout(&groups);
        if pages.len() == 1 || kept.len() <= 2 {
            let text = write_pdf(path, &pages, &format!("{headline} - Shabeeb Hasan"))?;
            return Ok((kept, text));
        }
        kept.pop(); // keep it to one page: drop the weakest project
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn widths_match_reportlab() {
        assert!((width("Hello World", false, 9.2) - 47.536_4).abs() < 1e-9);
        assert!((width("é€—", false, 10.0) - 21.12).abs() < 1e-9);
    }

    #[test]
    fn breaks_and_forced_breaks() {
        let lines = break_lines(&[t("one two"), br(), t("three")], 10.0, false, 1000.0);
        assert_eq!(lines.len(), 2);
        let narrow = break_lines(&[t("aaaa bbbb cccc")], 10.0, false, 40.0);
        assert_eq!(narrow.len(), 3);
    }
}
