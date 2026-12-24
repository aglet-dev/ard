//! Notebooks and PDF files through `ard read`.

mod common;

use std::fmt::Write as _;
use std::fs;
use std::path::Path;
use std::process::Output;

use common::{ard, directory, json_error, text};
use serde_json::{Value, json};

fn run(dir: &Path, args: &[&str]) -> Output {
    ard(args).current_dir(dir).output().unwrap()
}

/// Runs a call that must succeed and returns its standard output.
fn stdout(dir: &Path, args: &[&str]) -> String {
    let output = run(dir, args);
    assert_eq!(text(&output.stderr), "", "{args:?}");
    assert_eq!(output.status.code(), Some(0), "{args:?}");
    text(&output.stdout).to_owned()
}

fn read_json(dir: &Path, args: &[&str]) -> Value {
    let output = stdout(dir, &[&["--json"], args].concat());
    serde_json::from_str(&output).unwrap()
}

fn error(dir: &Path, args: &[&str]) -> String {
    let output = run(dir, args);
    assert_eq!(output.status.code(), Some(2), "{args:?}");
    assert_eq!(text(&output.stdout), "", "{args:?}");
    text(&output.stderr).to_owned()
}

/// Runs what `next:` says until it says nothing. Returns every line that was
/// printed and is not about the output.
fn read_to_the_end(dir: &Path, args: &[&str]) -> Vec<String> {
    let mut lines = Vec::new();
    let mut args: Vec<String> = args.iter().map(|&arg| arg.to_owned()).collect();
    for _ in 0..2000 {
        let words: Vec<&str> = args.iter().map(String::as_str).collect();
        let output = stdout(dir, &words);
        let body = output.lines().skip(1);
        lines.extend(body.clone().map(str::to_owned));
        let Some(next) = body
            .clone()
            .find_map(|line| line.strip_prefix("next: ard "))
        else {
            return lines;
        };
        args = next.split(' ').map(str::to_owned).collect();
    }
    panic!("it does not end");
}

mod notebook {
    use super::*;

    /// The way Jupyter writes it, with an image of 40,000 characters.
    fn sample() -> String {
        let image = "iVBORw0KGgo".repeat(4000);
        let notebook = json!({
            "cells": [
                {
                    "cell_type": "markdown",
                    "metadata": {},
                    "source": ["# Sales\n", "\n", format!("![](data:image/png;base64,{image})")]
                },
                {
                    "cell_type": "code",
                    "execution_count": 3,
                    "metadata": {},
                    "outputs": [
                        { "name": "stdout", "output_type": "stream", "text": ["loading\n", "done \"now\"\n"] },
                        { "name": "stderr", "output_type": "stream", "text": ["careful\n"] },
                        {
                            "data": {
                                "image/png": image,
                                "text/plain": ["<Figure size 640x480 with 1 Axes>"]
                            },
                            "metadata": {},
                            "output_type": "display_data"
                        },
                        {
                            "data": {
                                "text/html": ["<table>\n", "</table>"],
                                "text/plain": ["   a\n", "0  1"]
                            },
                            "execution_count": 3,
                            "metadata": {},
                            "output_type": "execute_result"
                        }
                    ],
                    "source": ["import pandas as pd\n", "pd.read_csv(\"a.csv\")"]
                },
                {
                    "cell_type": "code",
                    "execution_count": null,
                    "metadata": {},
                    "outputs": [{
                        "ename": "KeyError",
                        "evalue": "'b'",
                        "output_type": "error",
                        "traceback": ["\u{1b}[0;31mKeyError\u{1b}[0m  Traceback", "Cell 3\n----> 1 a['b']", "KeyError: 'b'"]
                    }],
                    "source": ["a['b']"]
                }
            ],
            "metadata": { "kernelspec": { "name": "python3" } },
            "nbformat": 4,
            "nbformat_minor": 5
        });
        pretty(&notebook)
    }

    /// One value a line, indented by one space.
    fn pretty(value: &Value) -> String {
        let mut out = serde_json::to_string_pretty(value).unwrap();
        out.push('\n');
        out
    }

    fn line_with(file: &str, text: &str) -> usize {
        file.lines().position(|line| line.contains(text)).unwrap() + 1
    }

    #[test]
    fn cells_and_text_output_keep_the_line_numbers_of_the_file() {
        let dir = directory("notebook");
        let file = sample();
        fs::write(dir.join("a.ipynb"), &file).unwrap();
        let n = |text: &str| line_with(&file, text);
        let image_lines = n("\"image/png\": ");
        let expected = format!(
            "a.ipynb:1-{total} of {total} | notebook, 3 cells; numbers are lines of the file; \
             --raw shows its JSON\n\
             -- cell 1: markdown\n\
             {}\t# Sales\n\
             {}\t\n\
             {}\t![](data:image/png;base64,[33 KB not shown])\n\
             -- cell 2: code [3]\n\
             {}\timport pandas as pd\n\
             {}\tpd.read_csv(\"a.csv\")\n\
             -- output\n\
             {}\tloading\n\
             {}\tdone \"now\"\n\
             -- stderr\n\
             {}\tcareful\n\
             -- output: image/png, 33 KB, not shown (line {image_lines} of the file)\n\
             -- output\n\
             {}\t   a\n\
             {}\t0  1\n\
             -- cell 3: code\n\
             {}\ta['b']\n\
             -- error\n\
             {}\tKeyError  Traceback\n\
             {frame}\tCell 3\n\
             {frame}\t----> 1 a['b']\n\
             {}\tKeyError: 'b'\n",
            n("# Sales"),
            n("# Sales") + 1,
            n("![]"),
            n("import pandas"),
            n("pd.read_csv"),
            n("loading"),
            n("done"),
            n("careful"),
            n("\"   a"),
            n("\"0  1"),
            n("\"a['b']\""),
            n("Traceback"),
            n("\"KeyError: 'b'"),
            total = file.lines().count(),
            frame = n("Cell 3"),
        );
        assert_eq!(stdout(&dir, &["read", "a.ipynb"]), expected);
        assert_eq!(stdout(&dir, &["a.ipynb"]), expected);
    }

    #[test]
    fn json_marks_the_headings() {
        let dir = directory("notebook_json");
        fs::write(dir.join("a.ipynb"), sample()).unwrap();
        let json = read_json(&dir, &["read", "a.ipynb"]);
        let data = &json["data"];
        assert_eq!(data["format"], "notebook");
        assert_eq!(data["encoding"], "utf-8");
        assert_eq!(data["remaining_lines"], 0);
        assert_eq!(data["lines"][0]["heading"], true);
        assert_eq!(data["lines"][0]["text"], "cell 1: markdown");
        assert_eq!(data["lines"][1]["text"], "# Sales");
        assert!(data["lines"][1].get("heading").is_none());
    }

    #[test]
    fn a_range_starts_inside_a_cell() {
        let dir = directory("notebook_range");
        let file = sample();
        fs::write(dir.join("a.ipynb"), &file).unwrap();
        let line = line_with(&file, "pd.read_csv").to_string();
        let output = stdout(&dir, &["read", "a.ipynb", "-s", &line, "-e", &line]);
        let (_, body) = output.split_once('\n').unwrap();
        let expected = format!("-- cell 2: code [3], continued\n{line}\tpd.read_csv(\"a.csv\")\n");
        assert_eq!(body, expected);
        let plain = stdout(&dir, &["read", &format!("a.ipynb:{line}"), "-N"]);
        assert!(
            plain.ends_with("continued\npd.read_csv(\"a.csv\")\n"),
            "{plain}"
        );
        // What is not shown can still be found by a search.
        let output = stdout(&dir, &["read", "a.ipynb:2-2"]);
        assert!(
            output.ends_with(
                "\n-- nothing to show here; add --raw to read these lines of the file\n"
            )
        );
        assert!(error(&dir, &["read", "a.ipynb", "-s", "9999"]).contains("past the end"));
    }

    #[test]
    fn raw_shows_the_file_and_goes_on_that_way() {
        let dir = directory("notebook_raw");
        let file = sample();
        fs::write(dir.join("a.ipynb"), &file).unwrap();
        let output = stdout(&dir, &["read", "a.ipynb", "--raw", "-n", "2"]);
        let total = file.lines().count();
        assert_eq!(
            output,
            format!("a.ipynb:1-2 of {total}\n1\t{{\n2\t  \"cells\": [\n")
        );
        let output = stdout(&dir, &["read", "a.ipynb", "--raw", "--max-chars", "60"]);
        let next = output.lines().last().unwrap();
        assert!(next.starts_with("next: ard read a.ipynb -s "), "{output}");
        assert!(next.ends_with(" --max-chars 60 --raw"), "{output}");
        // The commands of a search count columns in the file itself.
        let line = line_with(&file, "careful").to_string();
        let output = stdout(&dir, &["read", "a.ipynb", "-s", &line, "--col", "5"]);
        assert!(output.contains(", columns 5-"), "{output}");
    }

    #[test]
    fn following_next_reaches_every_line_once_the_source_is_after_its_output() {
        let dir = directory("notebook_next");
        let cells: Vec<Value> = (0..30)
            .map(|cell| {
                let lines = |what: &str, count: usize| -> Vec<String> {
                    (0..count).map(|n| format!("{what} {cell} {n}\n")).collect()
                };
                let output = json!({
                    "name": "stdout",
                    "output_type": "stream",
                    "text": lines("printed", cell % 7 * 5),
                });
                json!({
                    "cell_type": "code",
                    "execution_count": cell,
                    "outputs": [output],
                    "source": lines("code", cell % 5 * 9 + 1),
                })
            })
            .collect();
        let file = pretty(&json!({ "cells": cells, "metadata": {}, "nbformat": 4 }));
        fs::write(dir.join("a.ipynb"), &file).unwrap();
        let mut expected: Vec<String> = Vec::new();
        for (n, line) in (1..).zip(file.lines()) {
            let line = line.trim().trim_end_matches(',');
            if line.starts_with("\"code ") || line.starts_with("\"printed ") {
                let line: String = serde_json::from_str(line).unwrap();
                expected.push(format!("{n}\t{}", line.trim_end()));
            }
        }
        for budget in ["120", "400", "1000", "5000"] {
            let mut lines = read_to_the_end(&dir, &["read", "a.ipynb", "--max-chars", budget]);
            lines.retain(|line| line.starts_with(|c: char| c.is_ascii_digit()));
            lines.sort();
            lines.dedup();
            let mut expected = expected.clone();
            expected.sort();
            assert_eq!(lines, expected, "{budget}");
        }
    }

    #[test]
    fn long_output_is_shortened_unless_it_is_asked_for() {
        let dir = directory("notebook_long_output");
        let text: Vec<String> = (1..=200).map(|n| format!("step {n}\n")).collect();
        let output = json!({ "name": "stdout", "output_type": "stream", "text": text });
        let cell = json!({ "cell_type": "code", "outputs": [output], "source": ["train()"] });
        let file = pretty(&json!({ "cells": [cell], "metadata": {}, "nbformat": 4 }));
        fs::write(dir.join("a.ipynb"), &file).unwrap();
        let output = stdout(&dir, &["read", "a.ipynb"]);
        let left_out = line_with(&file, "\"step 31\\n\"");
        let note = format!(
            "\tstep 30\n-- 160 more lines of output: ard read a.ipynb -s {left_out} -e {}\n",
            left_out + 159
        );
        assert!(output.contains(&note), "{output}");
        assert!(output.ends_with("\tstep 200\n"), "{output}");
        assert!(!output.contains("truncated"), "{output}");
        let command = output.lines().find_map(|line| line.split_once(": ard "));
        let args: Vec<&str> = command.unwrap().1.split(' ').collect();
        let hidden = stdout(&dir, &args);
        assert!(hidden.contains("\tstep 31\n") && hidden.ends_with("\tstep 190\n"));
        assert!(!hidden.contains("more lines"), "{hidden}");
    }

    #[test]
    fn a_progress_bar_is_shown_as_it_ended() {
        let dir = directory("notebook_progress");
        let output = json!({
            "name": "stderr",
            "output_type": "stream",
            "text": ["\r", "  0%|\r", " 50%|\r", "100%|\n", "end"]
        });
        let cell = json!({ "cell_type": "code", "outputs": [output], "source": [] });
        let file = pretty(&json!({ "cells": [cell], "metadata": {}, "nbformat": 4 }));
        fs::write(dir.join("a.ipynb"), &file).unwrap();
        let n = line_with(&file, "100%");
        let output = stdout(&dir, &["read", "a.ipynb"]);
        let expected = format!("-- cell 1: code\n-- stderr\n{n}\t100%|\n{}\tend\n", n + 1);
        assert!(output.ends_with(&expected), "{output}");
    }

    #[test]
    fn a_notebook_in_one_line_is_numbered_by_what_is_shown() {
        let dir = directory("notebook_one_line");
        let cell = json!({
            "cell_type": "code",
            "execution_count": 1,
            "outputs": [{ "name": "stdout", "output_type": "stream", "text": "x\ny\n" }],
            "source": "a = 1\nprint(a)"
        });
        let file = json!({ "cells": [cell, cell], "metadata": {}, "nbformat": 4 }).to_string();
        fs::write(dir.join("a.ipynb"), &file).unwrap();
        let output = stdout(&dir, &["read", "a.ipynb"]);
        let expected = "a.ipynb:1-8 of 8 | notebook, 2 cells; numbers count the lines shown, not \
             those of the file; --raw shows its JSON\n\
             -- cell 1: code [1]\n1\ta = 1\n2\tprint(a)\n-- output\n3\tx\n4\ty\n\
             -- cell 2: code [1]\n5\ta = 1\n6\tprint(a)\n-- output\n7\tx\n8\ty\n";
        assert_eq!(output, expected);
        let output = stdout(&dir, &["read", "a.ipynb:6-7"]);
        assert!(
            output.ends_with("continued\n6\tprint(a)\n-- output\n7\tx\n"),
            "{output}"
        );
    }

    #[test]
    fn what_is_no_notebook_is_shown_as_it_is() {
        let dir = directory("notebook_damaged");
        for (file, total) in [
            ("<<<<<<< HEAD\n{}\n", 2),
            ("[]\n", 1),
            ("{\"a\": 1}\n", 1),
            ("", 0),
        ] {
            fs::write(dir.join("a.ipynb"), file).unwrap();
            let output = stdout(&dir, &["read", "a.ipynb"]);
            let (header, _) = output.split_once('\n').unwrap();
            assert!(
                header.contains("not a valid notebook, shown as it is"),
                "{header}"
            );
            let json = read_json(&dir, &["read", "a.ipynb"]);
            assert_eq!(json["data"]["total_lines"], total);
            assert!(json["data"].get("format").is_none());
        }
    }

    #[test]
    fn a_line_longer_than_the_budget_does_not_stop_the_reading() {
        let dir = directory("notebook_long_line");
        let cell = |text: String| json!({ "cell_type": "raw", "metadata": {}, "source": [text] });
        let cells = [cell("x".repeat(5000)), cell("end".to_owned())];
        let file = pretty(&json!({ "cells": cells, "metadata": {}, "nbformat": 4 }));
        fs::write(dir.join("a.ipynb"), &file).unwrap();
        let output = stdout(&dir, &["read", "a.ipynb"]);
        let n = line_with(&file, "xxx");
        let whole = format!("whole line {n}: ard read a.ipynb -s {n} -e {n} --max-line-len 5000\n");
        let whole =
            whole
                .replacen("whole line", "next", 1)
                .replacen(&format!("next {n}"), "next", 1);
        assert!(output.ends_with(&whole), "{output}");
        assert!(
            stdout(&dir, &["read", "a.ipynb", "--max-line-len", "5000"])
                .contains(&"x".repeat(5000))
        );
        let lines = read_to_the_end(&dir, &["read", "a.ipynb", "--max-chars", "100"]);
        assert!(
            lines.iter().any(|line| line.ends_with("\tend")),
            "{lines:?}"
        );
    }
}

#[cfg(feature = "pdf")]
mod pdf {
    use super::*;

    /// A PDF with a page for each content. `F` is Helvetica, `J` a Japanese font
    /// that is not embedded, and `U` one that does not name its characters.
    fn pdf(pages: &[&str]) -> Vec<u8> {
        let mut objects = vec![
            "<</Type/Catalog/Pages 2 0 R>>".to_owned(),
            String::new(),
            "<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>".to_owned(),
            "<</Type/Font/Subtype/Type0/BaseFont/Ryumin-Light/Encoding/UniJIS-UTF16-H\
             /DescendantFonts[<</Type/Font/Subtype/CIDFontType0/BaseFont/Ryumin-Light\
             /CIDSystemInfo<</Registry(Adobe)/Ordering(Japan1)/Supplement 5>>/DW 1000>>]>>"
                .to_owned(),
            "<</Type/Font/Subtype/Type0/BaseFont/Unnamed/Encoding/Identity-H\
             /DescendantFonts[<</Type/Font/Subtype/CIDFontType2/BaseFont/Unnamed\
             /CIDSystemInfo<</Registry(Adobe)/Ordering(Identity)/Supplement 0>>/DW 1000>>]>>"
                .to_owned(),
            "<</Type/XObject/Subtype/Image/Width 1/Height 1/ColorSpace/DeviceGray\
             /BitsPerComponent 8/Length 1>>\nstream\nx\nendstream"
                .to_owned(),
        ];
        let mut kids = String::new();
        for content in pages {
            let page = objects.len() + 1;
            let _ = write!(kids, "{page} 0 R ");
            objects.push(format!(
                "<</Type/Page/Parent 2 0 R/MediaBox[0 0 600 800]/Contents {} 0 R/Resources\
                 <</Font<</F 3 0 R/J 4 0 R/U 5 0 R>>/XObject<</I 6 0 R>>>>>>",
                page + 1
            ));
            objects.push(format!(
                "<</Length {}>>\nstream\n{content}\nendstream",
                content.len()
            ));
        }
        objects[1] = format!("<</Type/Pages/Count {}/Kids[{kids}]>>", pages.len());
        let mut file = "%PDF-1.7\n".to_owned();
        let mut offsets = Vec::new();
        for (index, object) in objects.iter().enumerate() {
            offsets.push(file.len());
            let _ = write!(file, "{} 0 obj\n{object}\nendobj\n", index + 1);
        }
        let start = file.len();
        let size = objects.len() + 1;
        let _ = write!(file, "xref\n0 {size}\n0000000000 65535 f \n");
        for offset in offsets {
            let _ = writeln!(file, "{offset:010} 00000 n ");
        }
        let _ = write!(
            file,
            "trailer\n<</Size {size}/Root 1 0 R>>\nstartxref\n{start}\n%%EOF"
        );
        file.into_bytes()
    }

    /// Lines of text at a place of the page.
    fn block(x: usize, y: usize, lines: &[&str]) -> String {
        let mut out = format!("BT /F 10 Tf 12 TL {x} {y} Td\n");
        for line in lines {
            let _ = writeln!(out, "({line}) Tj T*");
        }
        out + "ET\n"
    }

    const LEFT: [&str; 4] = [
        "The left column has text that",
        "runs over several lines, and",
        "all of it is to be read before",
        "the first line of the other.",
    ];
    const RIGHT: [&str; 4] = [
        "The right column comes after",
        "it, although its lines stand at",
        "the same height, so that they",
        "could be taken for one line.",
    ];

    #[test]
    fn the_text_is_shown_page_by_page() {
        let dir = directory("pdf");
        let pages = [
            &*block(50, 700, &["First page", "with two lines"]),
            "BT /J 12 Tf 50 700 Td <65E5672C8A9E306E6587> Tj ET",
            &block(50, 700, &["Last page"]),
        ];
        fs::write(dir.join("a.pdf"), pdf(&pages)).unwrap();
        assert_eq!(
            stdout(&dir, &["read", "a.pdf"]),
            "a.pdf:1-3 of 3 pages | text of a PDF\n\
             -- page 1\nFirst page\nwith two lines\n-- page 2\n日本語の文\n-- page 3\nLast page\n"
        );
        assert_eq!(
            stdout(&dir, &["a.pdf:3"]),
            "a.pdf:3 of 3 pages | text of a PDF\n-- page 3\nLast page\n"
        );
        let json = read_json(&dir, &["read", "a.pdf", "-s", "2"]);
        assert_eq!(json["data"]["format"], "pdf");
        assert_eq!(json["data"]["total_lines"], 3);
        let lines = json!([
            { "n": 2, "text": "日本語の文", "truncated_chars": 0 },
            { "n": 3, "text": "Last page", "truncated_chars": 0 },
        ]);
        assert_eq!(json["data"]["lines"], lines);
        assert_eq!(
            error(&dir, &["read", "a.pdf", "-s", "4"]),
            "error: start page 4 is past the end of 'a.pdf', which has 3 pages\n"
        );
    }

    #[test]
    fn columns_are_read_one_after_the_other_and_tables_by_row() {
        let dir = directory("pdf_columns");
        // The lines of both columns are drawn in turns.
        let mut columns = block(50, 740, &["A title above both of the columns"]);
        for (index, (left, right)) in LEFT.iter().zip(RIGHT).enumerate() {
            columns += &block(50, 700 - 12 * index, &[left]);
            columns += &block(300, 700 - 12 * index, &[right]);
        }
        let mut table = String::new();
        for (index, row) in [
            ["Name", "Size"],
            ["a.rs", "12"],
            ["b.rs", "7"],
            ["c.rs", "30"],
        ]
        .iter()
        .enumerate()
        {
            table += &block(50, 700 - 12 * index, &row[..1]);
            table += &block(300, 700 - 12 * index, &row[1..]);
        }
        fs::write(dir.join("a.pdf"), pdf(&[&columns, &table])).unwrap();
        let output = stdout(&dir, &["read", "a.pdf"]);
        let expected = format!(
            "-- page 1\nA title above both of the columns\n\n{}\n\n{}\n\
             -- page 2\nName  Size\na.rs  12\nb.rs  7\nc.rs  30\n",
            LEFT.join("\n"),
            RIGHT.join("\n")
        );
        assert!(output.ends_with(&expected), "{output}");
    }

    #[test]
    fn a_long_page_is_continued_and_then_the_next_one() {
        let dir = directory("pdf_long");
        let lines: Vec<String> = (1..=50).map(|n| format!("line {n} of the page")).collect();
        let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
        let page = block(50, 700, &lines);
        fs::write(dir.join("a.pdf"), pdf(&[&page, &block(50, 700, &["end"])])).unwrap();
        let output = stdout(&dir, &["read", "a.pdf", "--max-chars", "400"]);
        assert!(output.starts_with("a.pdf:1 of 2 pages | text of a PDF | truncated\n"));
        let col = lines[..18].iter().map(|line| line.len() + 1).sum::<usize>() + 1;
        let ending = format!(
            "\nline 18 of the page\n... [truncated {} chars]\n\
             next: ard read a.pdf -s 1 --col {col} --max-chars 400\n\
             after that: ard read a.pdf -s 2 --max-chars 400\n",
            lines.join("\n").len() + 1 - col,
        );
        assert!(output.ends_with(&ending), "{output}");
        let rest = stdout(
            &dir,
            &["read", "a.pdf", "-s", "1", "--col", &col.to_string()],
        );
        assert!(rest.contains("-- page 1\nline 19 of the page\n"), "{rest}");
        assert!(rest.ends_with("\nline 50 of the page\n"), "{rest}");
        // A page that does not fit any more is left for the next command.
        let output = stdout(&dir, &["read", "a.pdf", "--max-chars", "1005"]);
        assert!(
            output.ends_with("\nnext: ard read a.pdf -s 2 --max-chars 1005\n"),
            "{output}"
        );
        assert!(
            error(&dir, &["read", "a.pdf", "-s", "2", "--col", "9"])
                .contains("column 9 is past the end of page 2, which has 3 characters")
        );
    }

    #[test]
    fn pages_without_text_say_so() {
        let dir = directory("pdf_no_text");
        let image = "q 600 0 0 800 0 0 cm /I Do Q";
        let unnamed = "BT /U 12 Tf 50 700 Td <0102030405060708> Tj ET";
        fs::write(dir.join("scan.pdf"), pdf(&[image, image, image])).unwrap();
        assert_eq!(
            stdout(&dir, &["read", "scan.pdf"]),
            "scan.pdf:1-3 of 3 pages | text of a PDF | no text found\n\
             -- pages 1-3: no text, only images, as in a scan\n"
        );
        let pages = ["", unnamed, "0 0 9 9 re f", &block(50, 700, &["text"])];
        fs::write(dir.join("a.pdf"), pdf(&pages)).unwrap();
        assert_eq!(
            stdout(&dir, &["read", "a.pdf"]),
            "a.pdf:1-4 of 4 pages | text of a PDF\n\
             -- page 1: empty\n\
             -- page 2: its text cannot be read: the fonts do not name their characters\n\
             -- page 3: no text, only drawings\n\
             -- page 4\ntext\n"
        );
        let mixed = format!("{}{unnamed}", block(50, 720, &["known text"]));
        fs::write(dir.join("b.pdf"), pdf(&[&mixed])).unwrap();
        let output = stdout(&dir, &["read", "b.pdf"]);
        assert!(
            output.contains(" | 1 unknown character shown as U+FFFD\n"),
            "{output}"
        );
    }

    #[test]
    fn invisible_text_over_a_scan_is_found_and_double_text_shown_once() {
        let dir = directory("pdf_ocr");
        let page = "q 600 0 0 800 0 0 cm /I Do Q BT 3 Tr /F 10 Tf 50 700 Td (Scanned) Tj ET";
        let bold = "BT /F 10 Tf 50 700 Td (Bold) Tj 0.3 0 Td (Bold) Tj ET";
        fs::write(dir.join("a.pdf"), pdf(&[page, bold])).unwrap();
        let output = stdout(&dir, &["read", "a.pdf"]);
        assert!(
            output.ends_with("-- page 1\nScanned\n-- page 2\nBold\n"),
            "{output}"
        );
    }

    #[test]
    fn encrypted_and_damaged_files_fail_with_the_reason() {
        let dir = directory("pdf_refused");
        let samples = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/pdf");
        for name in ["needs-password.pdf", "owner-password.pdf"] {
            fs::copy(samples.join(name), dir.join(name)).unwrap();
        }
        assert_eq!(
            error(&dir, &["read", "needs-password.pdf"]),
            "error: cannot read 'needs-password.pdf': it is encrypted and needs a password, \
             which ard does not take\n"
        );
        // Everyone may open this one.
        let output = stdout(&dir, &["read", "owner-password.pdf"]);
        assert!(output.ends_with("\nSecret text\n"), "{output}");
        fs::write(dir.join("a.pdf"), "%PDF-1.7\nnothing").unwrap();
        assert_eq!(
            error(&dir, &["read", "a.pdf"]),
            "error: cannot read 'a.pdf': it is not a valid PDF\n"
        );
        json_error(&run(&dir, &["--json", "read", "a.pdf"]), "io");
        let file = pdf(&[&block(50, 700, &["text"])]);
        // Cut off, and with bytes changed: any result but a crash is fine.
        for length in (0..file.len()).step_by(37) {
            fs::write(dir.join("a.pdf"), &file[..length]).unwrap();
            let code = run(&dir, &["read", "a.pdf"]).status.code();
            assert!(matches!(code, Some(0 | 2)), "{length}: {code:?}");
        }
    }

    /// A PDF whose only page has these streams, the first of which is drawn.
    fn with_streams(streams: &[(String, Vec<u8>)]) -> Vec<u8> {
        let mut file = b"%PDF-1.7\n1 0 obj\n<</Type/Catalog/Pages 2 0 R>>\nendobj\n\
            2 0 obj\n<</Type/Pages/Count 1/Kids[3 0 R]>>\nendobj\n\
            3 0 obj\n<</Type/Page/Parent 2 0 R/MediaBox[0 0 600 800]/Contents 4 0 R\
            /Resources<</XObject<</X 5 0 R>>>>>>\nendobj\n"
            .to_vec();
        for (index, (entries, data)) in streams.iter().enumerate() {
            let (n, length) = (index + 4, data.len());
            file.extend(format!("{n} 0 obj\n<<{entries}/Length {length}>>\nstream\n").bytes());
            file.extend(data);
            file.extend(b"\nendstream\nendobj\n");
        }
        file.extend(b"trailer\n<</Root 1 0 R>>\n");
        file
    }

    #[test]
    fn a_page_that_takes_too_long_is_given_up() {
        let dir = directory("pdf_slow");
        // Each form draws the next one three times.
        let mut streams = vec![(String::new(), b"/X Do".to_vec())];
        streams.extend((5..35).map(|n| {
            let entries = format!(
                "/Type/XObject/Subtype/Form/BBox[0 0 600 800]/Resources<</XObject<</X {} 0 R>>>>",
                n + 1
            );
            (entries, b"/X Do /X Do /X Do".to_vec())
        }));
        fs::write(dir.join("a.pdf"), with_streams(&streams)).unwrap();
        assert_eq!(
            error(&dir, &["read", "a.pdf"]),
            "error: cannot read 'a.pdf': page 1: it takes more than 10 seconds to read\n"
        );
    }

    /// Compressed data that unfolds to so many spaces: one, and then copies of
    /// 258 bytes.
    fn compressed_spaces(count: usize) -> Vec<u8> {
        let mut data = vec![0x78, 0x9C];
        let (mut byte, mut length) = (0_u8, 0);
        let mut push = |bits: &[u8]| {
            for bit in bits {
                byte |= bit << length;
                length += 1;
                if length == 8 {
                    data.push(byte);
                    (byte, length) = (0, 0);
                }
            }
        };
        push(&[1, 1, 0]);
        push(&[0, 1, 0, 1, 0, 0, 0, 0]);
        for _ in 0..count / 258 {
            push(&[1, 1, 0, 0, 0, 1, 0, 1, 0, 0, 0, 0, 0]);
        }
        push(&[0; 15]);
        data
    }

    #[test]
    fn a_page_that_takes_too_much_memory_is_given_up() {
        let dir = directory("pdf_large");
        let stream = |size| ("/Filter/FlateDecode".to_owned(), compressed_spaces(size));
        fs::write(dir.join("a.pdf"), with_streams(&[stream(5_000_000)])).unwrap();
        let output = stdout(&dir, &["read", "a.pdf"]);
        assert!(output.ends_with("-- page 1: empty\n"), "{output}");
        fs::write(dir.join("a.pdf"), with_streams(&[stream(1_200_000_000)])).unwrap();
        let message = error(&dir, &["read", "a.pdf"]);
        // A slow machine runs out of time first.
        assert!(
            message.contains("it needs more than 1 GB of memory") || message.contains("10 seconds"),
            "{message}"
        );
    }

    #[test]
    fn other_commands_take_it_for_a_binary_file() {
        let dir = directory("pdf_binary");
        fs::write(dir.join("a.pdf"), pdf(&[&block(50, 700, &["needle"])])).unwrap();
        fs::write(dir.join("a.txt"), "needle\n").unwrap();
        let output = stdout(&dir, &["search", "needle"]);
        assert_eq!(output, "1 match in 1 file\na.txt\n1:\tneedle\n");
        assert_eq!(
            error(&dir, &["read", "a.pdf", "--raw"]),
            "error: 'a.pdf' is a binary file; this prints its text: ard read a.pdf\n"
        );
    }

    #[test]
    fn documents_and_source_files_share_a_budget() {
        let dir = directory("documents_together");
        let pages = [&*block(50, 700, &["one"]), &block(50, 700, &["two"])];
        fs::write(dir.join("a.pdf"), pdf(&pages)).unwrap();
        fs::write(dir.join("b.rs"), "fn b() {}\n").unwrap();
        assert_eq!(
            stdout(&dir, &["read", "a.pdf:2", "b.rs"]),
            "a.pdf:2 of 2 pages | text of a PDF\n-- page 2\ntwo\nb.rs:1 of 1\n1\tfn b() {}\n"
        );
        let output = stdout(&dir, &["read", "b.rs", "a.pdf", "--max-chars", "30"]);
        assert!(
            output.ends_with("\nnext: ard read a.pdf:2- --max-chars 30\n"),
            "{output}"
        );
    }
}
