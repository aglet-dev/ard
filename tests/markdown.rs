//! Markdown files in `ard outline` and in the commands that build on it.

mod common;

use std::fs;
use std::path::Path;
use std::process::Command;

use common::{ard, directory, text};
use serde_json::{Value, json};

const GUIDE: &str = "\
---
title: Guide
# not a heading
---

Before all headings.

# The `ard` [guide](https://example.com)

Setup
-----

```sh
# not a heading
```

    # not a heading

<!--
# not a heading
-->

> # not a heading

- # not a heading

#### Deep ####

Text.


## 安装 {#install}

### Example

One.

### Example

Two.

## 2.3 `read <file>`
## 2.30 More
";

fn write(name: &str, file: &str, source: &str) -> std::path::PathBuf {
    let dir = directory(&format!("markdown_{name}"));
    fs::write(dir.join(file), source).unwrap();
    dir
}

/// Exit code, standard output and standard error.
fn run(dir: &Path, args: &[&str]) -> (i32, String, String) {
    let output = ard(args).current_dir(dir).output().unwrap();
    let [out, err] = [&output.stdout, &output.stderr].map(|bytes| text(bytes).to_owned());
    (output.status.code().unwrap(), out, err)
}

fn outline_of(name: &str, file: &str, source: &str) -> String {
    let dir = write(name, file, source);
    let (code, out, err) = run(&dir, &["outline", file]);
    assert_eq!((code, err.as_str()), (0, ""));
    out
}

const OUTLINE: &str = "\
guide.md | 43 lines | 8 sections | text before them: 1-6
8-43\t# The ard guide
10-29\t## Setup
27-29\t#### Deep
32-40\t## 安装
34-36\t### Example
38-40\t### Example
42\t## 2.3 read <file>
43\t## 2.30 More
";

#[test]
fn the_outline_lists_headings_with_the_lines_of_their_sections() {
    let source = GUIDE;
    assert_eq!(outline_of("outline", "guide.md", source), OUTLINE);
}

#[test]
fn line_breaks_of_windows_change_nothing() {
    let source = GUIDE.replace('\n', "\r\n");
    assert_eq!(outline_of("crlf", "guide.md", &source), OUTLINE);
}

#[test]
fn json_has_the_fields_of_other_outlines() {
    let dir = write("json", "a.md", "Text.\n\n# A\n## B\n### C\n## D\nText.\n\n");
    let (_, out, _) = run(&dir, &["outline", "a.md", "--json"]);
    let json: Value = serde_json::from_str(&out).unwrap();
    let data = &json["data"];
    assert_eq!(data["language"], "markdown");
    assert_eq!(data["before_headings"], json!({ "start": 1, "end": 1 }));
    assert_eq!(data["total_symbols"], 4);
    assert_eq!(
        data["symbols"][2],
        json!({
            "kind": "section",
            "name": "B::C",
            "start": 5,
            "end": 5,
            "depth": 2,
            "signature": "### C",
            "truncated_chars": 0,
        }),
        "the title of the document is not repeated"
    );
    let end = |index: usize| data["symbols"][index]["end"].as_u64().unwrap();
    assert_eq!([end(0), end(1), end(3)], [7, 5, 7]);
}

#[test]
fn files_without_headings_and_empty_files_have_no_sections() {
    let plain = outline_of("plain", "a.md", "Text.\n");
    assert_eq!(plain, "a.md | 1 line | no sections\n");
    let empty = outline_of("empty", "a.md", "");
    assert_eq!(empty, "a.md | 0 lines | no sections\n");
}

#[test]
fn front_matter_is_told_from_a_line_across_the_page() {
    let toml = outline_of("toml", "a.md", "+++\n# x\na = 1\n+++\n# A\n");
    assert!(toml.ends_with("before them: 1-4\n5\t# A\n"), "{toml}");
    let rule = outline_of("rule", "a.md", "---\nSome text.\n\n# A\n\n---\n");
    assert!(rule.ends_with("before them: 1-2\n4-6\t# A\n"), "{rule}");
    let open = outline_of("open", "a.md", "---\na: 1\n\n# A\n");
    assert!(open.ends_with("\n4\t# A\n"), "{open}");
}

#[test]
fn headings_are_shown_as_they_are_read() {
    let source = "\
# ![Logo](a.png) *Big* <b>news</b> &amp; __more__ {/*news*/}
##
## a\\_b `__init__` ~~old~~
# x # y #
";
    assert_eq!(
        outline_of("markup", "a.md", source),
        "a.md | 4 lines | 4 sections\n\
         1-3\t# Logo Big news & more\n\
         2\t## (untitled)\n\
         3\t## a_b __init__ old\n\
         4\t# x # y\n"
    );
}

#[test]
fn a_heading_can_follow_a_tag_in_mdx_only() {
    let source = "# A\n<Step>\n## B\n</Step>\n\n## C\n";
    let mdx = outline_of("mdx", "a.mdx", source);
    assert!(mdx.ends_with("1-6\t# A\n3-4\t## B\n6\t## C\n"), "{mdx}");
    let html = outline_of("html", "a.md", source);
    assert!(html.ends_with("1-6\t# A\n6\t## C\n"), "{html}");
}

#[test]
fn an_outline_goes_on_where_the_budget_ended() {
    let dir = write("skip", "guide.md", GUIDE);
    let (_, out, _) = run(&dir, &["outline", "guide.md", "--max-chars", "40"]);
    let header = "guide.md | 43 lines | sections 1-2 of 8 | text before them: 1-6 | truncated\n";
    assert!(out.starts_with(header), "{out}");
    assert!(out.ends_with("next: ard outline guide.md --skip 2 --max-chars 40\n"));
    let (_, out, _) = run(&dir, &["outline", "guide.md", "--skip", "7"]);
    assert_eq!(
        out,
        "guide.md | 43 lines | sections 8-8 of 8\n43\t## 2.30 More\n"
    );
    let (code, _, err) = run(&dir, &["outline", "guide.md", "--skip", "8"]);
    assert_eq!(code, 2);
    assert!(err.contains("has 8 sections"), "{err}");
}

#[test]
fn a_long_heading_is_cut_without_a_hint() {
    let source = format!("# {}\n", "word ".repeat(100));
    let out = outline_of("long", "a.md", &source);
    assert!(out.starts_with("a.md | 1 line | 1 section\n1\t# word"));
    assert!(out.ends_with(" chars]\n"), "{out}");
}

#[test]
fn a_section_is_found_by_its_heading_as_listed_as_written_or_in_part() {
    let dir = write("symbol", "guide.md", GUIDE);
    for (name, lines) in [
        ("Setup", "10-29"),
        ("setup", "10-29"),
        ("Setup::Deep", "27-29"),
        ("安装", "32-40"),
        ("2.3 read <file>", "42"),
        ("## 2.3 `read <file>`", "42"),
        ("2.3", "42"),
        ("2.30", "43"),
        ("::the ARD guide", "8-43"),
    ] {
        let (code, out, err) = run(&dir, &["symbol", "guide.md", name]);
        assert_eq!((code, err.as_str()), (0, ""), "{name}");
        let header = format!("guide.md:{lines} | section ");
        assert!(out.starts_with(&header), "{name}: {out}");
    }
    let (code, _, err) = run(&dir, &["symbol", "guide.md", "3"]);
    assert_eq!(code, 1, "{err}");
    let (code, _, err) = run(&dir, &["symbol", "guide.md", "Setpu"]);
    assert_eq!(code, 1);
    assert_eq!(
        err,
        "error: no section 'Setpu' in 'guide.md'\nsimilar: Setup\n\
         all sections: ard outline guide.md\n"
    );
}

#[test]
fn sections_of_the_same_name_are_told_apart() {
    let dir = write("same", "guide.md", GUIDE);
    let (code, _, err) = run(&dir, &["symbol", "guide.md", "Example"]);
    assert_eq!(code, 3);
    assert_eq!(
        err,
        "error: 'Example' is the name of 2 sections in 'guide.md'\n\
         34-36\tsection 安装::Example | ### Example\n\
         38-40\tsection 安装::Example | ### Example\n\
         select one: ard symbol guide.md Example --line 34\n"
    );
    let (code, out, _) = run(&dir, &["symbol", "guide.md", "Example", "--line", "39"]);
    assert_eq!(code, 0);
    assert!(out.starts_with("guide.md:38-40 | "), "{out}");
}

#[test]
fn search_shows_lines_near_a_match_and_names_the_section() {
    let body = (1..=30).map(|n| format!("Line {n}.\n")).collect::<String>();
    let dir = write("search", "a.md", &format!("# A\n\n## B\n\n{body}"));
    let (_, out, _) = run(&dir, &["search", "Line 15", "-W", "-C", "1"]);
    assert_eq!(
        out,
        "1 match in 1 file\na.md\n@@ section B, lines 3-34\n\
         18\tLine 14.\n19:\tLine 15.\n20\tLine 16.\n"
    );
}

#[test]
fn a_long_file_points_to_its_outline() {
    let dir = write("hint", "a.md", &format!("# A\n{}", "Text.\n".repeat(50)));
    let (_, out, _) = run(&dir, &["read", "a.md", "--max-chars", "50"]);
    assert!(out.ends_with("\noutline: ard outline a.md\n"), "{out}");
}

#[test]
fn a_diff_names_the_sections_that_changed() {
    let before = "## A\n\nOne.\n\n## B\n\nTwo.\n\n### C\n\nThree.\n";
    let dir = write("diff", "a.md", before);
    let git = |args: &[&str]| {
        let mut command = Command::new("git");
        common::isolate(&mut command);
        let identity = ["-c", "user.name=t", "-c", "user.email=t@example.com"];
        let status = command.args(identity).args(args).current_dir(&dir).output();
        assert!(status.unwrap().status.success(), "{args:?}");
    };
    git(&["init", "-q"]);
    git(&["add", "."]);
    git(&["commit", "-qm", "one"]);
    let after = "# Title\n\n## A\n\nOne.\n\n## B\n\nTwo!\n\n### C\n\nThree.\n\n## D\n\nNew.\n";
    fs::write(dir.join("a.md"), after).unwrap();
    let (code, out, _) = run(&dir, &["diff", "--stat"]);
    assert_eq!(code, 0);
    assert!(
        out.contains("a.md | +Title, B, +D\n"),
        "a new title does not make the rest new: {out}"
    );
    let (_, out, _) = run(&dir, &["diff", "a.md", "b"]);
    assert!(out.starts_with("a.md | section B | +1 -1 | "), "{out}");
    let (_, out, _) = run(&dir, &["diff", "a.md"]);
    assert!(out.contains("\n@@ section Title\n"), "{out}");
}
