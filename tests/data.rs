//! JSON, YAML and TOML files in `ard outline` and `ard symbol`.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use common::{ard, directory, text};
use serde_json::{Value, json};

const PACKAGE: &str = r#"{
  "name": "tool",
  "version": "1.2.3",
  "scripts": {
    "build": "tsc",
    "test": "vitest --token=hunter2"
  },
  "files": ["dist", "bin"],
  // The registry.
  "publishConfig": {
    "registry": "https://user:hunter2@example.com",
    "retry": { "count": 3 }
  },
  "private": true
}
"#;

const WORKFLOW: &str = "\
name: CI
on: [push]

# Two of them.
jobs:
  build:
    runs-on: ubuntu-latest
    env:
      API_TOKEN: hunter2
    steps:
      - uses: actions/checkout@v4
      - name: Test all
        run: |
          cargo test
          cargo clippy

  release:
    runs-on: ubuntu-latest
    steps:
      - name: Publish
        run: cargo publish
";

const LOCK: &str = r#"# Generated.
version = 4

[[package]]
name = "serde"
version = "1.0.2"

[[package]]
name = "syn"
version = "1.0.9"
dependencies = [
 "serde",
]

[[package]]
name = "syn"
version = "2.0.1"

[target.'cfg(unix)'.dependencies]
libc = { version = "0.2", features = ["std"] }
"#;

fn write(name: &str, content: impl AsRef<[u8]>) -> PathBuf {
    // Tests run at the same time, and some use the same names.
    static COUNT: AtomicUsize = AtomicUsize::new(0);
    let count = COUNT.fetch_add(1, Ordering::Relaxed);
    let dir = directory(&format!("data_{count}"));
    fs::write(dir.join(name), content).unwrap();
    dir
}

/// Output, errors and exit code.
fn run(dir: &Path, args: &[&str]) -> (String, String, Option<i32>) {
    let output = ard(args).current_dir(dir).output().unwrap();
    let [out, errors] = [&output.stdout, &output.stderr].map(|bytes| text(bytes).to_owned());
    (out, errors, output.status.code())
}

fn stdout(dir: &Path, args: &[&str]) -> String {
    let (out, errors, code) = run(dir, args);
    assert_eq!((errors.as_str(), code), ("", Some(0)), "{args:?}");
    out
}

fn run_json(dir: &Path, args: &[&str]) -> Value {
    let args = [args, &["--json"]].concat();
    serde_json::from_str(&run(dir, &args).0).unwrap()
}

#[test]
fn an_outline_gives_keys_and_no_values() {
    let dir = write("package.json", PACKAGE);
    assert_eq!(
        stdout(&dir, &["outline", "package.json"]),
        "package.json | 15 lines | 5 parts\n\
         2-3\tname, version\n\
         4-7\tscripts | 2 keys: build, test\n\
         8\tfiles\n\
         9-13\tpublishConfig | 2 keys: registry, retry\n\
         14\tprivate\n",
    );
    let dir = write("ci.yml", WORKFLOW);
    assert_eq!(
        stdout(&dir, &["outline", "ci.yml"]),
        "ci.yml | 21 lines | 8 parts\n\
         1-2\tname, on\n\
         4-21\tjobs | 2 keys\n\
         6-15\t  build | 3 keys: runs-on, env, steps\n\
         10-15\t    steps | 2 items\n\
         11\t      [0] actions/checkout@v4 | 1 key: uses\n\
         12-15\t      [1] Test all | 2 keys: name, run\n\
         17-21\t  release | 2 keys: runs-on, steps\n\
         19-21\t    steps | 1 item with name, run: Publish\n"
    );
    let dir = write("Cargo.lock", LOCK);
    assert_eq!(
        stdout(&dir, &["outline", "Cargo.lock"]),
        "Cargo.lock | 20 lines | 6 parts\n\
         1-2\tversion\n\
         4-17\tpackage | 3 items\n\
         4-6\t  [0] serde | 2 keys: name, version\n\
         8-13\t  [1] syn | 3 keys: name, version, dependencies\n\
         15-17\t  [2] syn | 2 keys: name, version\n\
         19-20\ttarget.cfg(unix).dependencies | 1 key: libc\n"
    );
    let json = run_json(&dir, &["outline", "Cargo.lock"]);
    let data = &json["data"];
    assert_eq!(data["language"], "toml");
    assert_eq!(data["symbols"][3]["name"], "package[1]");
    assert_eq!(data["symbols"][3]["kind"], "item");
    assert_eq!(data["symbols"][5]["name"], "target.cfg(unix).dependencies");
}

#[test]
fn a_part_is_read_by_its_path() {
    let package = write("package.json", PACKAGE);
    let test = "package.json:6 | key scripts::test\n6\t    \"test\": \"vitest --token=hunter2\"\n";
    for name in [
        "scripts.test",
        "scripts::test",
        "test",
        ".scripts.test",
        "$.scripts.test",
        ".scripts[\"test\"]",
        "Scripts.Test",
    ] {
        assert_eq!(stdout(&package, &["symbol", "package.json", name]), test);
    }
    // The comment belongs to what is below it.
    let out = stdout(&package, &["symbol", "package.json", "publishConfig", "-N"]);
    assert!(out.contains("\n  // The registry.\n"), "{out}");

    let schema = write("a.json", "{ \"$schema\": \"x\" }");
    let out = stdout(&schema, &["symbol", "a.json", "$schema"]);
    assert!(out.starts_with("a.json:1 | key $schema\n"), "{out}");

    let workflow = write("ci.yml", WORKFLOW);
    for (name, first) in [
        (
            "jobs.build.steps[1].run",
            "ci.yml:13-15 | key jobs::build::steps[1]::run",
        ),
        (
            "jobs.build.steps[1]",
            "ci.yml:12-15 | item jobs::build::steps[1]",
        ),
        ("Test all", "ci.yml:12-15 | item jobs::build::steps[1]"),
        (
            "Test all.run",
            "ci.yml:13-15 | key jobs::build::steps[1]::run",
        ),
        ("Publish", "ci.yml:20-21 | item jobs::release::steps[0]"),
        // The outermost one, although steps have a name as well.
        ("name", "ci.yml:1 | key name"),
    ] {
        let out = stdout(&workflow, &["symbol", "ci.yml", name]);
        assert_eq!(out.lines().next(), Some(first), "{name}");
    }

    let lock = write("Cargo.lock", LOCK);
    for (name, first) in [
        ("serde", "Cargo.lock:4-6 | item package[0]"),
        ("serde.version", "Cargo.lock:6 | key package[0]::version"),
        ("package[2]", "Cargo.lock:15-17 | item package[2]"),
        (
            "target.'cfg(unix)'.dependencies.libc",
            "Cargo.lock:20 | key target.cfg(unix).dependencies::libc",
        ),
        (
            "libc.features",
            "Cargo.lock:20 | key target.cfg(unix).dependencies::libc::features",
        ),
    ] {
        let out = stdout(&lock, &["symbol", "Cargo.lock", name]);
        assert_eq!(out.lines().next(), Some(first), "{name}");
    }
}

#[test]
fn several_parts_of_one_name_are_listed_with_their_paths() {
    let dir = write("Cargo.lock", LOCK);
    let (out, errors, code) = run(&dir, &["symbol", "Cargo.lock", "syn"]);
    assert_eq!((out.as_str(), code), ("", Some(3)));
    let quote = if cfg!(windows) { '"' } else { '\'' };
    assert_eq!(
        errors,
        format!(
            "error: 'syn' is the name of 2 parts in 'Cargo.lock'\n\
         8-13\titem package[1] | syn | 3 keys: name, version, dependencies\n\
         15-17\titem package[2] | syn | 2 keys: name, version\n\
         select one: ard symbol Cargo.lock {quote}package[1]{quote}\n"
        )
    );
    let one = stdout(&dir, &["symbol", "Cargo.lock", "syn", "--line", "16"]);
    assert!(one.starts_with("Cargo.lock:15-17 | item package[2]\n"));

    let (_, errors, code) = run(&dir, &["symbol", "Cargo.lock", "serde.versoin"]);
    assert_eq!(code, Some(1));
    assert!(errors.contains("no part 'serde.versoin' in"), "{errors}");
    assert!(errors.contains("\nsimilar: version\n"), "{errors}");

    // A package comes before its mentions in others.
    let lock = r#"{ "packages": {
        "node_modules/a": {
          "dependencies": { "@x/b": "^1" }
        },
        "node_modules/@x/b": {
          "version": "1.0.0"
        } } }"#;
    let dir = write("package-lock.json", lock);
    let (_, errors, _) = run(&dir, &["symbol", "package-lock.json", "@x/b"]);
    let candidates: Vec<&str> = errors.lines().skip(1).take(2).collect();
    assert_eq!(
        candidates,
        [
            "5-7\tkey packages::node_modules/@x/b | 1 key: version",
            "3\tkey packages::node_modules/a::dependencies::@x/b"
        ]
    );
    let out = stdout(&dir, &["symbol", "package-lock.json", "@x/b.version"]);
    assert!(out.starts_with("package-lock.json:6 | key packages::node_modules/@x/b::version\n"));
}

#[test]
fn of_a_long_line_only_the_part_is_printed() {
    let padding = "x".repeat(400);
    let source =
        format!(r#"{{"é":"{padding}","server":{{"port":80,"name":"{padding}"}},"last":[1,2]}}"#);
    let dir = write("a.min.json", &source);
    let out = stdout(&dir, &["outline", "a.min.json"]);
    assert_eq!(
        out,
        "a.min.json | 1 line | 3 parts\n\
         1\té\n\
         1\tserver | 2 keys: port, name\n\
         1\tlast\n\
         read one: ard symbol a.min.json server\n"
    );
    let column = |part: &str| source.find(part).unwrap() + 1 - "é".len() + 1;
    let start = column("\"port\"");
    let out = stdout(&dir, &["symbol", "a.min.json", "server.port"]);
    let end = start + 8;
    assert_eq!(
        out,
        format!("a.min.json:1, columns {start}-{end} | key server::port\n1\t\"port\":80\n")
    );
    let json = run_json(&dir, &["symbol", "a.min.json", "last"]);
    let data = &json["data"];
    let start = column("\"last\"");
    assert_eq!(
        data["symbol"]["columns"],
        json!({"start": start, "end": start + 11})
    );
    assert_eq!(
        data["lines"],
        json!([{"n": 1, "text": "\"last\":[1,2]", "truncated_chars": 0}])
    );
    assert_eq!(
        (&data["col"], &json["truncated"]),
        (&json!(start), &json!(false))
    );

    // What does not fit goes on in the same line.
    let json = run_json(
        &dir,
        &["symbol", "a.min.json", "server", "--max-chars", "100"],
    );
    assert_eq!(json["truncated"], true);
    let next: Vec<&str> = json["next"]
        .as_array()
        .unwrap()
        .iter()
        .map(|arg| arg.as_str().unwrap())
        .collect();
    assert_eq!(next[..5], ["ard", "read", "a.min.json", "-s", "1"]);
    let shown = json["data"]["lines"][0]["text"].as_str().unwrap();
    let col: usize = next[6].parse().unwrap();
    assert_eq!(col, column("\"server\"") + shown.chars().count());
}

#[test]
fn several_documents_and_values_are_items() {
    let dir = write(
        "k8s.yaml",
        "kind: Service\nmetadata:\n  name: web\nspec:\n  ports: [80]\n---\n\
         kind: Deployment\nmetadata:\n  name: web\nspec: &spec\n  a: 1\n  b: *spec\n",
    );
    assert_eq!(
        stdout(&dir, &["outline", "k8s.yaml"]),
        "k8s.yaml | 12 lines | 3 parts\n\
         1-5\t[0] Service web | 3 keys: kind, metadata, spec\n\
         7-12\t[1] Deployment web | 3 keys\n\
         10-12\t  spec | 2 keys: a, b\n"
    );
    for name in ["Deployment web.spec", "[1].spec"] {
        let out = stdout(&dir, &["symbol", "k8s.yaml", name]);
        assert!(out.starts_with("k8s.yaml:10-12 | key [1]::spec\n"), "{out}");
    }

    let lines = (0..500).map(|n| format!("{{\"id\": {n}, \"text\": \"hunter2\"}}\n"));
    let dir = write("log.jsonl", lines.collect::<String>());
    assert_eq!(
        stdout(&dir, &["outline", "log.jsonl"]),
        "log.jsonl | 500 lines | 1 part\n1-500\t500 items with id, text\n"
    );
}

#[test]
fn long_files_get_a_short_outline() {
    let entry = |n| format!("    \"key{n}\": {{\n      \"a\": 1,\n      \"b\": [2]\n    }}");
    let entries: Vec<String> = (0..2000).map(entry).collect();
    let source = format!("{{\n  \"all\": {{\n{}\n  }}\n}}\n", entries.join(",\n"));
    let dir = write("long.json", &source);
    let out = stdout(&dir, &["outline", "long.json"]);
    assert_eq!(out.lines().count(), 2, "{out}");
    assert!(
        out.contains("\n2-8003\tall | 2000 keys: key0, key1, "),
        "{out}"
    );
    let out = stdout(&dir, &["symbol", "long.json", "key1999.b"]);
    assert_eq!(
        out,
        "long.json:8001 | key all::key1999::b\n8001\t      \"b\": [2]\n"
    );

    // Also if the outermost ones are that many.
    let source = format!("{{\n{}\n}}\n", entries.join(",\n"));
    let dir = write("wide.json", source);
    let out = stdout(&dir, &["outline", "wide.json"]);
    assert_eq!(out.lines().count(), 2, "{out}");
    assert!(out.trim_end().ends_with("… | 2000 keys"), "{out}");
}

#[test]
fn damaged_and_templated_files_still_have_an_outline() {
    let dir = write(
        "broken.json",
        "{\n  \"a\": {\n    \"b\": 1\n  },\n  \"c\": {\n    \"d\": 2\n",
    );
    let out = stdout(&dir, &["outline", "broken.json"]);
    assert!(
        out.starts_with("broken.json | 6 lines | 2 parts | partial: could not parse line 6\n"),
        "{out}"
    );
    let chart = "{{- if .Values.on }}\nkind: Service\nspec:\n  {{- with .Values.spec }}\n  type: {{ .type }}\n  port: 1\n  {{- end }}\n{{- end }}\n";
    let dir = write("chart.yaml", chart);
    let json = run_json(&dir, &["outline", "chart.yaml"]);
    assert_eq!(json["data"]["partial"], false);
    let out = stdout(&dir, &["symbol", "chart.yaml", "spec.port"]);
    assert_eq!(out, "chart.yaml:6 | key spec::port\n6\t  port: 1\n");

    for (name, source) in [
        ("deep.json", "[".repeat(200_000)),
        ("deep.toml", format!("a = {}", "[".repeat(200_000))),
        ("deep.yaml", "- ".repeat(200_000)),
        // Characters of several bytes where a key ends or could end.
        ("wide.yaml", "• a: 1\n漢字•: {•: 2}\n- é\n".to_owned()),
        ("wide.toml", "a = {\u{2028}b = 1}\n漢 = 'é'\n".to_owned()),
        ("wide.json", "{•: 漢, \"é\": [•]}".to_owned()),
        ("empty.json", String::new()),
        ("empty.yaml", "# nothing\n".to_owned()),
        ("scalar.json", "1\n".to_owned()),
    ] {
        let dir = write(name, source);
        let (out, errors, code) = run(&dir, &["outline", name]);
        assert_eq!((errors.as_str(), code), ("", Some(0)), "{name}");
        assert!(out.starts_with(name), "{out}");
        assert_eq!(run(&dir, &["symbol", name, "x.y"]).2, Some(1), "{name}");
    }
}

#[test]
fn other_commands_treat_data_as_text() {
    let dir = write("ci.yml", WORKFLOW);
    fs::write(dir.join("lib.rs"), "pub fn steps() {}\n").unwrap();
    // Keys do not get in the way of code.
    let out = stdout(&dir, &["symbol", "steps"]);
    assert!(out.starts_with("lib.rs:1 | function steps\n"), "{out}");
    assert_eq!(run(&dir, &["symbol", "runs-on"]).2, Some(1));
    let out = stdout(&dir, &["outline"]);
    assert!(out.contains("others: ci.yml"), "{out}");
    let out = stdout(&dir, &["search", "clippy", "ci.yml", "-W"]);
    assert!(out.contains("12") && !out.contains("@@"), "{out}");
    // A file that is cut points to its outline.
    let out = stdout(&dir, &["read", "ci.yml", "--max-chars", "100"]);
    assert!(out.contains("\noutline: ard outline ci.yml\n"), "{out}");
}

#[test]
fn scripts_without_an_extension_are_told_by_their_first_line() {
    let dir = write(
        "install",
        "#!/usr/bin/env bash\nTOKEN=hunter2\nrun() {\n  :\n}\n",
    );
    assert_eq!(
        stdout(&dir, &["outline", "install"]),
        "install | 5 lines | 2 symbols\n2\tvariable TOKEN\n3-5\tfunction run | run()\n"
    );
    let dir = write("LICENSE", "All rights reserved\n");
    let (_, errors, code) = run(&dir, &["outline", "LICENSE"]);
    assert_eq!(code, Some(2));
    assert!(
        errors.contains("files without an extension are not supported"),
        "{errors}"
    );
}
