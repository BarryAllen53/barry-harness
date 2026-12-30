#![allow(clippy::too_many_lines)]

use std::path::Path;

use serde_json::{Value, json};

use super::{calc::evaluate, calendar, json_data::rewrite, net, text};
use crate::{
    execute,
    tests::{clean, context, scratch},
};

fn put(root: &Path, name: &str, text: impl AsRef<[u8]>) {
    let path = root.join(name);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn read(root: &Path, name: &str) -> String {
    std::fs::read_to_string(root.join(name)).unwrap()
}

async fn ask(root: &Path, name: &str, args: Value) -> Result<String, String> {
    let outcome = execute(name, &args.to_string(), &context(root)).await;
    if outcome.is_error {
        Err(outcome.content)
    } else {
        Ok(outcome.content)
    }
}

async fn good(root: &Path, name: &str, args: Value) -> String {
    ask(root, name, args.clone())
        .await
        .unwrap_or_else(|error| panic!("{name} {args}: {error}"))
}

macro_rules! holds {
    ($text:expr, $($part:expr),+ $(,)?) => {{
        let text = $text;
        $(assert!(text.contains($part), "{:?} is missing in:\n{text}", $part);)+
    }};
}

macro_rules! lacks {
    ($text:expr, $($part:expr),+ $(,)?) => {{
        let text = $text;
        $(assert!(!text.contains($part), "{:?} is wrongly in:\n{text}", $part);)+
    }};
}

#[tokio::test]
async fn code_scans_find_the_problem_and_leave_clean_code_alone() {
    let root = scratch();
    put(
        &root,
        "bad.js",
        "// TODO later\nconsole.log(1);\ntry { a() } catch (e) {}\neval(x);\ndb.query(\"SELECT a FROM t WHERE id=\" + id);\nconst r = /(a+)+$/;\ncreateHash('md5');\nconst o = { rejectUnauthorized: false };\n// eslint-disable-next-line\nfetch('http://localhost:3000');\nit.only('x', f);\nsetTimeout(done, 5000);\n// const old = make();\n// old.run();\nconst p\u{0430}yload = 1;\n",
    );
    put(&root, "bad.ts", "const v = x as any;\n");
    let token = format!("ghp_{}", "a1B2c3D4e5".repeat(4));
    put(&root, "keys.py", format!("TOKEN = \"{token}\"\n"));
    let block = ["-----BEGIN RSA", "PRIVATE", "KEY-----\n"].join(" ");
    put(&root, "key.pem.txt", block);
    put(&root, "merge.txt", format!("{} HEAD\n", "<".repeat(7)));
    put(
        &root,
        "good.js",
        "export function add(a, b) {\n  return a + b;\n}\n",
    );
    for (action, place) in [
        ("todos", "bad.js:1"),
        ("debug_leftovers", "bad.js:2"),
        ("swallowed_errors", "bad.js:3"),
        ("unsafe_calls", "bad.js:4"),
        ("sql_injection", "bad.js:5"),
        ("slow_patterns", "bad.js:6"),
        ("weak_crypto", "bad.js:7"),
        ("insecure_transport", "bad.js:8"),
        ("suppressed_warnings", "bad.js:9"),
        ("machine_paths", "bad.js:10"),
        ("skipped_tests", "bad.js:11"),
        ("fixed_waits", "bad.js:12"),
        ("commented_code", "bad.js:13-14"),
        ("hidden_characters", "bad.js:15"),
        ("type_escapes", "bad.ts:1"),
        ("conflict_markers", "merge.txt:1"),
    ] {
        let found = good(&root, &format!("code_scan_{action}"), json!({})).await;
        holds!(&found, place);
        lacks!(&found, "good.js");
    }
    let found = good(&root, "code_scan_secrets", json!({})).await;
    holds!(
        &found,
        "key.pem.txt:1",
        "private key",
        "keys.py:1",
        "GitHub token",
        "hidden"
    );
    lacks!(&found, token.as_str());
    clean(&root);
}

#[tokio::test]
async fn code_measures_rank_and_connect_files() {
    let root = scratch();
    put(
        &root,
        "a.ts",
        "import { b } from './b';\nexport function plain(x: number) { return x; }\nexport function hard(a: number, c: number, d: number) {\n  if (a) { for (const i of []) { if (c && d) { return b; } } }\n  return 0;\n}\n",
    );
    put(
        &root,
        "b.ts",
        "import { plain } from './a';\nexport const b = 1;\nfunction hidden() { return plain(1); }\n",
    );
    put(&root, "c.ts", "export const lonely = 1;\n");
    put(&root, "a.test.ts", "import { plain } from './a';\n");
    put(&root, "old.rs", "pub fn gone() {}\npub fn kept() {}\n");
    put(
        &root,
        "new.rs",
        "pub fn kept() {}\npub fn fresh() {}\nfn inner() {}\n",
    );
    let text = good(&root, "code_measure_complexity", json!({"glob":"a.ts"})).await;
    assert!(text.lines().nth(1).unwrap().contains("hard"), "{text}");
    holds!(&text, "5 branches", "nesting 3");
    holds!(
        good(&root, "code_measure_parameters", json!({})).await,
        "3 parameters: hard"
    );
    let text = good(&root, "code_measure_import_cycles", json!({})).await;
    holds!(&text, "1 import cycles", "a.ts -> b.ts -> a.ts");
    let text = good(&root, "code_measure_test_gaps", json!({"glob":"*.ts"})).await;
    holds!(&text, "c.ts");
    lacks!(&text, "a.ts (");
    holds!(
        good(&root, "code_measure_languages", json!({})).await,
        "ts: 4 files",
        "rs: 2 files"
    );
    holds!(
        good(&root, "code_measure_outline", json!({"path":"a.ts"})).await,
        "3-6",
        "hard"
    );
    let text = good(&root, "code_measure_exports", json!({"path":"b.ts"})).await;
    lacks!(&text, "hidden");
    let text = good(
        &root,
        "code_measure_changed_api",
        json!({"path":"new.rs","other":"old.rs"}),
    )
    .await;
    holds!(&text, "removed pub fn gone", "added   pub fn fresh");
    lacks!(&text, "kept", "inner");
    clean(&root);
}

#[tokio::test]
async fn project_audits_report_real_gaps() {
    let root = scratch();
    put(
        &root,
        "package.json",
        r#"{"version":"1.2.0","scripts":{"build":"vite build"},"dependencies":{"react":"1","left-pad":"1"},"devDependencies":{"vite":"1"}}"#,
    );
    put(
        &root,
        "Cargo.toml",
        "[package]\nname = \"x\"\nversion = \"1.3.0\"\n",
    );
    put(
        &root,
        "src/app.jsx",
        "import React from 'react';\nconst k = process.env.API_URL;\napp.get('/users/:id', show);\nconst v = <div className=\"used\"><img src=\"/logo.png\"/><button onClick={() => x > 1}><XIcon/></button><button>Save</button></div>;\n",
    );
    put(
        &root,
        "src/app.css",
        ".used { color: red; }\n.dead:hover { color: blue; }\n",
    );
    put(&root, ".env.example", "OLD_KEY=\n");
    put(&root, "lang/en.json", r#"{"hi":"Hi {{name}}","bye":"Bye"}"#);
    put(&root, "lang/tr.json", r#"{"hi":"Selam","x":"y"}"#);
    put(
        &root,
        "README.md",
        "[a](missing.md) [b](package.json) [c](https://x.y)\n```\n[d](nope.md)\n```\n",
    );
    put(&root, "logo.png", "1");
    put(&root, "unused-picture.png", "1");
    put(
        &root,
        "Dockerfile",
        "FROM node:latest AS build\nCOPY . .\nRUN npm ci\nFROM build\n",
    );
    put(
        &root,
        ".github/workflows/ci.yml",
        "on: push\njobs:\n  a:\n    steps:\n      - uses: actions/checkout@v4\n      - run: echo ${{ github.head_ref }}\n",
    );
    let text = good(&root, "project_audit_unused_dependencies", json!({})).await;
    holds!(&text, "left-pad");
    lacks!(&text, "react", "vite");
    holds!(
        good(&root, "project_audit_versions", json!({})).await,
        "2 different versions",
        "1.3.0  Cargo.toml"
    );
    holds!(
        good(&root, "project_audit_environment", json!({})).await,
        "API_URL read at src/app.jsx:2, NOT documented",
        "OLD_KEY documented but never read"
    );
    holds!(
        good(&root, "project_audit_routes", json!({})).await,
        "GET /users/:id  src/app.jsx:3"
    );
    holds!(
        good(
            &root,
            "project_audit_translations",
            json!({"path":"lang","base":"en"})
        )
        .await,
        "tr missing bye",
        "tr extra x",
        "placeholders differ in hi"
    );
    let text = good(&root, "project_audit_accessibility", json!({})).await;
    holds!(&text, "image without alt text", "control without a name");
    assert_eq!(text.matches("control without").count(), 1, "{text}");
    let text = good(&root, "project_audit_unused_styles", json!({})).await;
    holds!(&text, ".dead");
    lacks!(&text, ".used");
    let text = good(&root, "project_audit_dead_links", json!({})).await;
    holds!(&text, "missing.md");
    lacks!(&text, "package.json", "nope.md");
    let text = good(&root, "project_audit_unused_assets", json!({})).await;
    holds!(&text, "unused-picture.png");
    lacks!(&text, "logo.png");
    let text = good(&root, "project_audit_dockerfiles", json!({})).await;
    holds!(
        &text,
        "Dockerfile:1 image without a fixed version",
        "Dockerfile:3 dependencies installed after",
        "runs as root"
    );
    lacks!(&text, "Dockerfile:4");
    holds!(
        good(&root, "project_audit_workflows", json!({})).await,
        "actions/checkout is not pinned",
        "ci.yml:6 text written by outsiders",
        "does not limit token"
    );
    holds!(
        good(&root, "project_audit_commands", json!({})).await,
        "build: vite build"
    );
    holds!(
        good(&root, "project_audit_stack", json!({})).await,
        "React (package.json)",
        "Rust",
        "GitHub Actions"
    );
    clean(&root);
}

fn git(root: &Path, args: &[&str]) {
    let done = std::process::Command::new("git")
        .current_dir(root)
        .args([
            "-c",
            "user.name=Ada",
            "-c",
            "user.email=ada@example.com",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.autocrlf=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        done.status.success(),
        "{args:?} {}",
        String::from_utf8_lossy(&done.stderr)
    );
}

#[tokio::test]
async fn git_history_answers_questions_about_the_past() {
    let root = scratch();
    git(&root, &["init", "-q", "-b", "main"]);
    let commit = |message: &str| {
        git(&root, &["add", "-A"]);
        git(&root, &["commit", "-q", "-m", message]);
    };
    put(&root, "a.txt", "one\n");
    put(&root, "b.txt", "one\n");
    put(&root, "old.txt", "bye\n");
    commit("feat: start");
    git(&root, &["tag", "v1"]);
    put(&root, "a.txt", "one\nneedle\n");
    put(&root, "b.txt", "two\n");
    commit("fix: second");
    std::fs::remove_file(root.join("old.txt")).unwrap();
    commit("remove old file");
    git(&root, &["checkout", "-q", "-b", "side", "v1"]);
    put(&root, "a.txt", "different\n");
    commit("side work");
    git(&root, &["checkout", "-q", "main"]);
    let h = |action: &str| format!("git_history_{action}");
    let c = |action: &str| format!("git_compare_{action}");
    let root = root.as_path();
    holds!(
        good(root, &h("hotspots"), json!({})).await,
        "2 commits, 2 changed lines  a.txt"
    );
    holds!(
        good(root, &h("owners"), json!({})).await,
        "1 people made half",
        "100% Ada"
    );
    holds!(
        good(root, &h("coupling"), json!({"file":"a.txt"})).await,
        "2 times together (100%)  a.txt  +  b.txt"
    );
    holds!(
        good(root, &h("search_code"), json!({"text":"needle"})).await,
        "fix: second"
    );
    let text = good(root, &h("search_messages"), json!({"text":"SECOND"})).await;
    holds!(&text, "fix: second");
    lacks!(&text, "start");
    holds!(
        good(
            root,
            &h("line_history"),
            json!({"path":"b.txt","start":1,"end":1})
        )
        .await,
        "-one",
        "+two"
    );
    assert_eq!(
        good(root, &h("file_at"), json!({"path":"b.txt","revision":"v1"})).await,
        "one"
    );
    holds!(
        good(root, &h("deleted_files"), json!({})).await,
        "old.txt  (",
        "remove old file"
    );
    holds!(good(root, &h("contributors"), json!({})).await, "3\tAda");
    holds!(
        good(root, &h("rhythm"), json!({})).await,
        "months with commits",
        " 3"
    );
    holds!(
        good(root, &h("first_seen"), json!({"path":"a.txt"})).await,
        "feat: start"
    );
    holds!(good(root, &h("reflog"), json!({})).await, "checkout");
    holds!(
        good(root, &h("release_notes"), json!({"from":"v1"})).await,
        "Fixed\n- fix: second",
        "Removed\n- remove old file"
    );
    holds!(
        good(root, &h("renames"), json!({})).await,
        "No results found"
    );
    holds!(
        good(root, &c("branches"), json!({"left":"side"})).await,
        "1 commits only on side",
        "2 commits only on HEAD"
    );
    holds!(
        good(root, &c("conflicts"), json!({"left":"side"})).await,
        "would conflict",
        "a.txt"
    );
    holds!(
        good(root, &c("conflicts"), json!({"left":"v1"})).await,
        "would be clean"
    );
    holds!(good(root, &c("large_files"), json!({})).await, "a.txt");
    holds!(good(root, &c("unpushed"), json!({})).await, "side work");
    holds!(
        good(root, &c("stale_branches"), json!({})).await,
        "side",
        "main"
    );
    holds!(good(root, &c("merged_branches"), json!({})).await, "main");
    holds!(good(root, &c("describe"), json!({})).await, "v1-2-g");
    holds!(
        good(
            root,
            &c("rebased"),
            json!({"base":"v1","old":"side","new":"side"})
        )
        .await,
        "side work"
    );
    holds!(
        good(root, &c("unresolved"), json!({})).await,
        "Nothing found"
    );
    holds!(
        good(root, &c("submodules"), json!({})).await,
        "Nothing found"
    );
    holds!(
        good(root, &c("ignored_by"), json!({"path":"a.txt"})).await,
        "No ignore rule"
    );
    put(root, "b.txt", "two  \n");
    holds!(
        good(root, &c("whitespace"), json!({})).await,
        "trailing whitespace"
    );
    holds!(good(root, &c("functions"), json!({})).await, "b.txt");
    assert!(
        ask(
            root,
            &h("file_at"),
            json!({"path":"b.txt","revision":"--output=x"})
        )
        .await
        .is_err()
    );
    assert!(
        ask(root, &c("branches"), json!({"left":"nope"}))
            .await
            .is_err()
    );
    clean(root);
}

#[tokio::test]
async fn file_scans_and_peeks_read_without_changing() {
    let root = scratch();
    put(&root, "a/one.txt", "same content\n");
    put(&root, "b/one.txt", "same content\n");
    put(&root, "b/two.txt", "x\r\ny\n");
    put(&root, "b/empty.txt", "");
    put(&root, "fake.png", "not a picture");
    put(
        &root,
        "real.bin",
        b"\x89PNG\r\n\x1a\n\0\0hello world\0h\0i\0d\0d\0e\0n\0\0",
    );
    std::fs::create_dir_all(root.join("hollow")).unwrap();
    let f = |action: &str| format!("file_scan_{action}");
    let p = |action: &str| format!("file_peek_{action}");
    let root = root.as_path();
    holds!(
        good(root, &f("duplicates"), json!({})).await,
        "13 B wasted",
        "a/one.txt",
        "b/one.txt"
    );
    holds!(
        good(root, &f("largest"), json!({"limit":1})).await,
        "and 5 more"
    );
    holds!(good(root, &f("recent"), json!({})).await, "UTC  a/one.txt");
    let text = good(root, &f("empty"), json!({})).await;
    holds!(&text, "b/empty.txt", "hollow/");
    lacks!(&text, "a/\n", "one.txt");
    holds!(
        good(root, &f("encodings"), json!({})).await,
        "b/two.txt: mixed line endings",
        "fake.png: no final newline"
    );
    holds!(
        good(root, &f("wrong_types"), json!({})).await,
        "fake.png does not hold png",
        "real.bin holds png"
    );
    holds!(
        good(root, &f("folder_sizes"), json!({})).await,
        "3 files  b/"
    );
    holds!(
        good(root, &f("compare_folders"), json!({"path":"a","other":"b"})).await,
        "1 identical",
        "only in the second: two.txt"
    );
    holds!(
        good(root, &f("manifest"), json!({"path":"b/empty.txt"})).await,
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855  b/empty.txt"
    );
    holds!(
        good(root, &f("bad_names"), json!({})).await,
        "No risky names"
    );
    holds!(
        good(root, &f("links"), json!({})).await,
        "No symbolic links"
    );
    holds!(
        good(root, &f("extensions"), json!({})).await,
        "txt: 4 files"
    );
    let long = (1..=30_000)
        .map(|n| format!("line {n}"))
        .collect::<Vec<_>>()
        .join(
            "
",
        );
    put(root, "big.log", &long);
    assert_eq!(
        good(root, &p("tail"), json!({"path":"big.log","lines":2}))
            .await
            .lines()
            .skip(1)
            .collect::<Vec<_>>(),
        ["line 29999", "line 30000"]
    );
    holds!(
        good(root, &p("hex"), json!({"path":"real.bin","length":16})).await,
        "00000000  89 50 4e 47",
        ".PNG"
    );
    holds!(
        good(root, &p("strings"), json!({"path":"real.bin"})).await,
        "hello world",
        "hidden"
    );
    holds!(
        good(root, &p("identify"), json!({"path":"real.bin"})).await,
        "png data"
    );
    holds!(
        good(
            root,
            &p("compare_text"),
            json!({"path":"a/one.txt","other":"b/two.txt"})
        )
        .await,
        "-same content",
        "+x"
    );
    let text = good(
        root,
        &p("lines"),
        json!({"path":"big.log","numbers":[5, 100],"around":1}),
    )
    .await;
    holds!(&text, "4: line 4", "6: line 6", "…", "101: line 101");
    lacks!(&text, "7: line 7");
    assert!(
        ask(root, &p("tail"), json!({"path":"../outside.txt"}))
            .await
            .is_err()
    );
    image::RgbaImage::new(3, 2)
        .save(root.join("ok.png"))
        .unwrap();
    holds!(
        good(root, &p("image"), json!({"path":"ok.png"})).await,
        "3 x 2",
        "can be transparent"
    );
    clean(root);
}

#[tokio::test]
async fn file_changes_are_exact_and_safe() {
    let root = scratch();
    let root = root.as_path();
    let c = |action: &str| format!("file_change_{action}");
    put(root, "a.txt", "one\r\ntwo\r\nthree\r\n");
    put(root, "b.txt", "two\n");
    let many = json!({"paths":["a.txt","b.txt"],"find":"two","replace":"2","dry_run":true});
    holds!(
        good(root, &c("replace_many"), many.clone()).await,
        "2 files would change"
    );
    assert_eq!(read(root, "b.txt"), "two\n");
    let mut many = many;
    many["dry_run"] = json!(false);
    good(root, &c("replace_many"), many.clone()).await;
    assert_eq!(read(root, "a.txt"), "one\r\n2\r\nthree\r\n");
    assert_eq!(read(root, "b.txt"), "2\n");
    assert!(ask(root, &c("replace_many"), many).await.is_err());
    good(
        root,
        &c("replace_many"),
        json!({"paths":["a.txt"],"find":"(o)(ne)","replace":"$2$1","regex":true}),
    )
    .await;
    good(
        root,
        &c("insert_lines"),
        json!({"path":"a.txt","line":1,"text":"new","expect":"neo"}),
    )
    .await;
    assert_eq!(read(root, "a.txt"), "neo\r\nnew\r\n2\r\nthree\r\n");
    assert!(
        ask(
            root,
            &c("delete_lines"),
            json!({"path":"a.txt","start":1,"end":1,"expect":"wrong"})
        )
        .await
        .is_err()
    );
    good(
        root,
        &c("delete_lines"),
        json!({"path":"a.txt","start":2,"end":3,"expect":"new"}),
    )
    .await;
    assert_eq!(read(root, "a.txt"), "neo\r\nthree\r\n");
    put(root, "l.txt", "c\nb\na\nb");
    good(
        root,
        &c("move_lines"),
        json!({"path":"l.txt","start":1,"end":1,"line":4,"expect":"c"}),
    )
    .await;
    assert_eq!(read(root, "l.txt"), "b\na\nb\nc\n");
    good(
        root,
        &c("sort_lines"),
        json!({"path":"l.txt","unique":true}),
    )
    .await;
    assert_eq!(read(root, "l.txt"), "a\nb\nc\n");
    good(root, &c("append"), json!({"path":"deep/n.txt","text":"x"})).await;
    good(
        root,
        &c("append"),
        json!({"path":"deep/n.txt","text":"y\n"}),
    )
    .await;
    assert_eq!(read(root, "deep/n.txt"), "x\ny\n");
    put(root, "m.txt", "\u{feff}a  \r\nb");
    good(
        root,
        &c("normalize"),
        json!({"paths":["m.txt"],"line_endings":"lf","trailing_spaces":true}),
    )
    .await;
    assert_eq!(read(root, "m.txt"), "a\nb\n");
    good(root, &c("copy"), json!({"path":"b.txt","to":"copy/b.txt"})).await;
    assert!(
        ask(root, &c("copy"), json!({"path":"a.txt","to":"copy/b.txt"}))
            .await
            .is_err()
    );
    good(
        root,
        &c("move"),
        json!({"path":"copy/b.txt","to":"moved.txt"}),
    )
    .await;
    assert!(!root.join("copy/b.txt").exists());
    assert!(
        ask(root, &c("move"), json!({"path":"moved.txt","to":"a.txt"}))
            .await
            .is_err()
    );
    assert!(
        ask(
            root,
            &c("move"),
            json!({"path":"moved.txt","to":"../out.txt"})
        )
        .await
        .is_err()
    );
    assert!(
        ask(
            root,
            &c("append"),
            json!({"path":".git/hooks/pre-commit","text":"x"})
        )
        .await
        .is_err()
    );
    good(
        root,
        &c("zip"),
        json!({"paths":["a.txt","deep"],"to":"out.zip"}),
    )
    .await;
    holds!(
        good(root, "file_peek_archive", json!({"path":"out.zip"})).await,
        "2 entries",
        "deep/n.txt"
    );
    assert_eq!(
        good(
            root,
            "file_peek_archive_file",
            json!({"path":"out.zip","name":"deep/n.txt"})
        )
        .await,
        "x\ny\n"
    );
    good(root, &c("unzip"), json!({"path":"out.zip","to":"in"})).await;
    assert_eq!(read(root, "in/deep/n.txt"), "x\ny\n");
    assert!(
        ask(root, &c("unzip"), json!({"path":"out.zip","to":"in"}))
            .await
            .is_err()
    );
    clean(root);
}

#[tokio::test]
async fn unsafe_archives_are_refused_before_anything_is_written() {
    use std::io::Write as _;
    let root = scratch();
    let mut writer = zip::ZipWriter::new(std::fs::File::create(root.join("evil.zip")).unwrap());
    for name in ["fine.txt", "../../evil.txt"] {
        writer
            .start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(b"x").unwrap();
    }
    writer.finish().unwrap();
    let refused = ask(
        &root,
        "file_change_unzip",
        json!({"path":"evil.zip","to":"out"}),
    )
    .await;
    assert!(refused.unwrap_err().contains("unsafe name"));
    assert!(!root.join("out").exists());
    clean(&root);
}

#[test]
fn json_edits_keep_the_rest_of_the_file_untouched() {
    let text = "{\n  \"z\": 1,\n  \"scripts\": {\n    \"b\": \"x\"\n  },\n  \"list\": [1, 2],\n  \"none\": {}\n}\n";
    let set = |pointer, value| rewrite(text, pointer, Some(value)).unwrap();
    assert_eq!(set("/z", "2"), text.replace("\"z\": 1", "\"z\": 2"));
    assert_eq!(
        set("/scripts/a", "\"y\""),
        text.replace("\"b\": \"x\"", "\"b\": \"x\",\n    \"a\": \"y\"")
    );
    assert_eq!(set("/list/-", "3"), text.replace("[1, 2]", "[1, 2, 3]"));
    assert_eq!(
        set("/none/a~1b", "true"),
        text.replace("{}", "{\n    \"a/b\": true\n  }")
    );
    let cut = |pointer| rewrite(text, pointer, None).unwrap();
    assert_eq!(cut("/z"), text.replace("\"z\": 1,\n  ", ""));
    assert_eq!(cut("/none"), text.replace(",\n  \"none\": {}", ""));
    assert_eq!(cut("/list/0"), text.replace("[1, 2]", "[2]"));
    for bad in ["z", "/missing/a", "/list/9", "/z/q"] {
        assert!(rewrite(text, bad, Some("1")).is_err(), "{bad}");
    }
    assert!(rewrite(text, "/missing", None).is_err());
}

#[tokio::test]
async fn json_tools_query_compare_validate_and_type() {
    let root = scratch();
    let root = root.as_path();
    let j = |action: &str| format!("data_json_{action}");
    let text = r#"{"users":[{"name":"Ann","age":3},{"name":"Bob","city":null}],"v":{"version":1}}"#;
    put(root, "a.json", text);
    put(
        root,
        "b.json",
        text.replace("Bob", "Rob").replace(",\"city\":null", ""),
    );
    put(
        root,
        "s.json",
        r##"{"type":"object","required":["id"],"properties":{"users":{"type":"array","items":{"$ref":"#/$defs/u"}}},"$defs":{"u":{"type":"object","properties":{"name":{"type":"string","minLength":4},"age":{"type":"string"}}}}}"##,
    );
    put(root, "c.toml", "[package]\nname = \"x\"\n");
    holds!(
        good(
            root,
            &j("query"),
            json!({"path":"a.json","query":"users[*].name"})
        )
        .await,
        "users[0].name = \"Ann\"",
        "users[1].name = \"Bob\""
    );
    holds!(
        good(
            root,
            &j("query"),
            json!({"path":"a.json","query":"**.version"})
        )
        .await,
        "1 values",
        "v.version = 1"
    );
    holds!(
        good(
            root,
            &j("query"),
            json!({"path":"c.toml","query":"package.name"})
        )
        .await,
        "\"x\""
    );
    holds!(
        good(
            root,
            &j("search"),
            json!({"path":"a.json","pattern":"^Bob$"})
        )
        .await,
        "users[1].name"
    );
    holds!(
        good(root, &j("shape"), json!({"path":"a.json"})).await,
        "users[*].age: integer x1, missing in 1 of 2"
    );
    holds!(
        good(
            root,
            &j("compare"),
            json!({"path":"a.json","other":"b.json"})
        )
        .await,
        "changed users[1].name",
        "removed users[1].city"
    );
    holds!(
        good(
            root,
            &j("validate"),
            json!({"path":"a.json","schema":"s.json"})
        )
        .await,
        "(top): id is missing",
        "users[0].name: 3 characters",
        "users[0].age: expected string"
    );
    holds!(
        good(root, &j("flatten"), json!({"text":"{\"a\":{\"b c\":[1]}}"})).await,
        "a[\"b c\"][0] = 1"
    );
    holds!(
        good(root, &j("weight"), json!({"path":"a.json"})).await,
        "users[*]"
    );
    holds!(
        good(
            root,
            &j("types"),
            json!({"path":"a.json","language":"typescript"})
        )
        .await,
        "export interface User {",
        "age?: number;",
        "users: User[];"
    );
    holds!(
        good(
            root,
            &j("types"),
            json!({"text":"{\"type\":1,\"createdAt\":\"x\"}","language":"rust"})
        )
        .await,
        "pub r#type: i64",
        "#[serde(rename = \"createdAt\")]",
        "pub created_at: String"
    );
    holds!(
        good(
            root,
            &j("types"),
            json!({"text":"[{\"a\":1}]","language":"python"})
        )
        .await,
        "TypedDict(\"Root\"",
        "list[Root]"
    );
    holds!(
        good(
            root,
            &j("types"),
            json!({"text":"{\"a_b\":1.5}","language":"go"})
        )
        .await,
        "AB float64 `json:\"a_b\"`"
    );
    clean(root);
}

#[tokio::test]
async fn table_tools_work_on_quoted_and_uneven_data() {
    let root = scratch();
    let root = root.as_path();
    let t = |action: &str| format!("data_table_{action}");
    put(
        root,
        "a.csv",
        "id,name,city,score\n1,\"Ann, A\",Rome,10\n2,Bob,Oslo,9\n3,Cem,Rome,\n",
    );
    put(
        root,
        "b.csv",
        "id,name,city,score\n1,\"Ann, A\",Rome,11\n4,Dan,Bonn,1\n",
    );
    put(root, "c.csv", "id;country\n1;IT\n9;NO\n");
    holds!(
        good(root, &t("profile"), json!({"path":"a.csv"})).await,
        "3 rows",
        "score: number from 9 to 10, average 9.5000; 1 empty"
    );
    let text = good(
        root,
        &t("query"),
        json!({"path":"a.csv","where":["score >= 9"],"sort":"-score","columns":["name"]}),
    )
    .await;
    assert_eq!(text, "2 rows\nname\nAnn, A\nBob");
    holds!(
        good(
            root,
            &t("group"),
            json!({"path":"a.csv","by":["city"],"value":"score"})
        )
        .await,
        "Rome: 2 rows, sum 10.0000"
    );
    holds!(
        good(
            root,
            &t("join"),
            json!({"path":"a.csv","other":"c.csv","on":"id","columns":["name","country"]})
        )
        .await,
        "2 rows only in the first table, 1 only in the second",
        "Ann, A | IT"
    );
    holds!(
        good(
            root,
            &t("check"),
            json!({"text":"k,v\na,1\na, 2\nb\n","key":"k"})
        )
        .await,
        "row 2 repeats the key a",
        "row 2 has spaces around v",
        "row 3 has 1 cells"
    );
    holds!(
        good(
            root,
            &t("compare"),
            json!({"path":"a.csv","other":"b.csv","key":"id"})
        )
        .await,
        "changed 1: score: 10 -> 11",
        "removed 2",
        "added 4"
    );
    holds!(
        good(
            root,
            &t("outliers"),
            json!({"text":"n,x\n1,a\n2,a\n3,a\n2,a\n99,a\n","column":"n"})
        )
        .await,
        "row 5: 99"
    );
    let json = good(
        root,
        &t("convert"),
        json!({"text":"zip,n\n007,5\n","format":"jsonl"}),
    )
    .await;
    assert_eq!(
        serde_json::from_str::<Value>(&json).unwrap(),
        json!({"zip":"007","n":5})
    );
    holds!(
        good(root, &t("convert"), json!({"path":"a.csv","format":"csv"})).await,
        "1,\"Ann, A\",Rome,10"
    );
    holds!(
        good(
            root,
            &t("convert"),
            json!({"path":"c.csv","format":"markdown"})
        )
        .await,
        "| id | country |\n| --- | --- |"
    );
    assert!(
        ask(
            root,
            &t("query"),
            json!({"path":"a.csv","columns":["nope"]})
        )
        .await
        .unwrap_err()
        .contains("id, name")
    );
    clean(root);
}

#[tokio::test]
async fn log_tools_group_time_and_compare() {
    let root = scratch();
    let root = root.as_path();
    let l = |action: &str| format!("log_analyze_{action}");
    put(
        root,
        "a.log",
        "2026-01-01 10:00:00 GET /a took 12ms\n2026-01-01 10:00:01 GET /b took 1.5 s\n2026-01-01 11:30:00 ERROR user 17 failed\n2026-01-01 11:30:01 ERROR user 18 failed\n2026-01-01 11:30:02 done, 0 errors\n",
    );
    put(
        root,
        "b.log",
        "2026-01-02 10:00:00 ERROR user 5 failed\ndisk full\n",
    );
    put(
        root,
        "t.log",
        "boom Error: x\n    at a (f.js:1)\n    at b (f.js:2)\nok\nboom Error: x\n    at a (f.js:1)\n    at b (f.js:2)\nend\nend\n",
    );
    holds!(
        good(root, &l("patterns"), json!({"path":"a.log"})).await,
        "2 times, lines 3 to 4"
    );
    holds!(
        good(root, &l("rare"), json!({"path":"b.log"})).await,
        "disk full"
    );
    holds!(
        good(root, &l("errors"), json!({"path":"a.log"})).await,
        "1 kinds of errors"
    );
    holds!(
        good(root, &l("traces"), json!({"path":"t.log"})).await,
        "1 different stack traces",
        "2 times, first at line 2",
        "boom Error: x"
    );
    holds!(
        good(root, &l("timeline"), json!({"path":"a.log"})).await,
        "2026-01-01 10:00 2 lines, 0 errors",
        "2026-01-01 11:00 3 lines"
    );
    holds!(
        good(root, &l("gaps"), json!({"path":"a.log"})).await,
        "5399 s after line 2"
    );
    assert!(
        good(root, &l("slowest"), json!({"path":"a.log"}))
            .await
            .contains("slowest first\n1500 ms line 2")
    );
    holds!(
        good(root, &l("compare"), json!({"path":"a.log","other":"b.log"})).await,
        "1 patterns only in the second log",
        "disk full"
    );
    holds!(
        good(
            root,
            &l("around"),
            json!({"path":"a.log","find":"USER 17","lines":1})
        )
        .await,
        ">3:",
        " 2:",
        " 4:"
    );
    clean(root);
}

#[tokio::test]
async fn text_tools_convert_and_inspect() {
    let root = scratch();
    let root = root.as_path();
    let t = |action: &str| format!("text_tool_{action}");
    holds!(
        good(root, &t("compare"), json!({"text":"a\n","other":"b\n"})).await,
        "-a",
        "+b"
    );
    holds!(
        good(root, &t("statistics"), json!({"text":"One two. Three!"})).await,
        "3 words, 2 sentences"
    );
    holds!(
        good(
            root,
            &t("extract"),
            json!({"text":"see https://a.b/c. and https://a.b/c","kind":"urls"})
        )
        .await,
        "https://a.b/c (2 times)"
    );
    holds!(
        good(
            root,
            &t("test_pattern"),
            json!({"pattern":"(?<y>\\d+)-(b)?","samples":["12-a","zz"],"replace":"$y"})
        )
        .await,
        "y = \"12\"",
        "2 = nothing",
        "becomes \"12a\"",
        "no match"
    );
    for (case, wanted) in [
        ("snake", "http_server_id"),
        ("camel", "httpServerId"),
        ("pascal", "HttpServerId"),
        ("constant", "HTTP_SERVER_ID"),
        ("kebab", "http-server-id"),
    ] {
        assert_eq!(
            good(
                root,
                &t("change_case"),
                json!({"values":["HTTPServerId"],"case":case})
            )
            .await,
            wanted
        );
    }
    assert_eq!(
        good(
            root,
            &t("change_case"),
            json!({"values":["Çığ Düştü!"],"case":"slug"})
        )
        .await,
        "cig-dustu"
    );
    for format in ["base64", "base64url", "url", "hex", "html", "json"] {
        let packed = good(
            root,
            &t("encode"),
            json!({"text":"ş <a> & \"b\"","format":format}),
        )
        .await;
        assert_eq!(
            good(root, &t("decode"), json!({"text":packed,"format":format})).await,
            "ş <a> & \"b\"",
            "{format}"
        );
    }
    holds!(
        good(root, &t("hash"), json!({"text":"123456789"})).await,
        "crc32 cbf43926",
        "sha256 15e2b0d3c33891ebb0f1ef609ec419420c20e320ce94c65fbc8c3312448eb225"
    );
    assert!(
        good(
            root,
            &t("similarity"),
            json!({"text":"colour","candidates":["dollar","color"]})
        )
        .await
        .contains("first\n83% color")
    );
    holds!(
        good(
            root,
            &t("frequent_words"),
            json!({"text":"a b a b c","group":2})
        )
        .await,
        "2 a b"
    );
    assert_eq!(
        good(root, &t("align"), json!({"text":"a|bbb\nccc|d"})).await,
        "a   | bbb\nccc | d"
    );
    assert_eq!(
        good(
            root,
            &t("fill"),
            json!({"template":"Hi {{ name }}","values":{"name":"Ann"}})
        )
        .await,
        "Hi Ann"
    );
    assert!(
        ask(root, &t("fill"), json!({"template":"{{x}}","values":{}}))
            .await
            .is_err()
    );
    holds!(
        good(root, &t("characters"), json!({"text":"a\u{200b}"})).await,
        "1 characters",
        "U+200B zero width space"
    );
    holds!(
        good(
            root,
            &t("lists"),
            json!({"left":["a","b","b"],"right":["b","c"]})
        )
        .await,
        "in both (1): b",
        "only in the first (1): a",
        "repeated in the first (1): b"
    );
    let token = "eyJhbGciOiJub25lIn0.eyJleHAiOjB9.x";
    holds!(
        good(root, &t("read_token"), json!({"text":token})).await,
        "expires 1970-01-01 00:00:00 UTC",
        "not signed"
    );
    let ids = good(root, &t("identifiers"), json!({"count":3})).await;
    let ids: std::collections::BTreeSet<&str> = ids.lines().collect();
    assert_eq!(ids.len(), 3);
    assert!(
        ids.iter()
            .all(|id| id.len() == 36 && id.as_bytes()[14] == b'4')
    );
    assert_eq!(
        good(
            root,
            &t("wrap"),
            json!({"text":"aaaa bbbb cccc","width":11,"prefix":"# "})
        )
        .await,
        "# aaaa bbbb\n# cccc"
    );
    assert_eq!(text::distance("kitten", "sitting"), 3);
    clean(root);
}

#[test]
fn arithmetic_follows_the_usual_rules() {
    for (text, wanted) in [
        ("2+3*4", 14.0),
        ("(2+3)*4", 20.0),
        ("-2^2", -4.0),
        ("2^3^2", 512.0),
        ("2^-1", 0.5),
        ("1e3/4", 250.0),
        ("7 % 4", 3.0),
        ("max(1, 5, 3) - sqrt(16)", 1.0),
        ("2**3", 8.0),
    ] {
        assert!((evaluate(text).unwrap() - wanted).abs() < 1e-9, "{text}");
    }
    for bad in ["", "1/0", "2+", "(1", "foo(1)", "1 2", "sqrt(-1)", "1..2"] {
        assert!(evaluate(bad).is_err(), "{bad}");
    }
    assert!(evaluate(&"(".repeat(100_000)).is_err());
    assert!(evaluate(&"-".repeat(100_000)).is_err());
}

#[test]
fn calendar_round_trips_and_reads_offsets() {
    for day in (-800_000..800_000).step_by(37) {
        let (year, month, date) = calendar::civil(day);
        assert_eq!(calendar::days(year, month, date), day);
    }
    assert_eq!(calendar::parse("1970-01-01T02:00:00+02:00").unwrap(), 0);
    assert_eq!(calendar::parse("2024-02-29").unwrap(), 1_709_164_800);
    assert_eq!(calendar::weekday(calendar::days(2026, 12, 29)), "Tuesday");
    for bad in [
        "2023-02-29",
        "2024-13-01",
        "yesterday",
        "2024-01-01T25:00",
        "2024-01-01x",
        "2024-01-01T10:00:00+1",
        "ü024-01-01",
    ] {
        assert!(calendar::parse(bad).is_err(), "{bad}");
    }
}

#[tokio::test]
async fn calculations_are_exact() {
    let root = scratch();
    let root = root.as_path();
    let c = |action: &str| format!("calculate_{action}");
    assert_eq!(
        good(root, &c("expression"), json!({"expression":"0.1+0.2"})).await,
        "0.3"
    );
    assert_eq!(
        good(root, &c("expression"), json!({"expression":"10*10"})).await,
        "100"
    );
    holds!(
        good(root, &c("number_base"), json!({"value":"0xff"})).await,
        "decimal 255",
        "0b11111111",
        "8 bits"
    );
    holds!(
        good(
            root,
            &c("date_difference"),
            json!({"start":"2026-12-28","end":"2027-01-04"})
        )
        .await,
        "7 days",
        "5 working days"
    );
    holds!(
        good(
            root,
            &c("date_add"),
            json!({"start":"2024-01-31","months":1})
        )
        .await,
        "2024-02-29"
    );
    holds!(
        good(root, &c("timestamp"), json!({"value":"1709164800000"})).await,
        "2024-02-29 00:00:00 UTC"
    );
    assert_eq!(
        good(
            root,
            &c("schedule"),
            json!({"cron":"30 9 * * 1-5","start":"2026-12-31T10:00","count":2})
        )
        .await,
        "2027-01-01 09:30 Friday\n2027-01-04 09:30 Monday"
    );
    holds!(
        good(
            root,
            &c("schedule"),
            json!({"cron":"0 0 31 2 *","start":"2026-01-01"})
        )
        .await,
        "never runs"
    );
    assert!(
        ask(
            root,
            &c("schedule"),
            json!({"cron":"61 * * * *","start":"2026-01-01"})
        )
        .await
        .is_err()
    );
    holds!(
        good(root, &c("units"), json!({"value":100,"from":"C","to":"F"})).await,
        "212 °F"
    );
    holds!(
        good(
            root,
            &c("units"),
            json!({"value":1,"from":"GiB","to":"MiB"})
        )
        .await,
        "= 1024 MiB"
    );
    assert!(
        ask(root, &c("units"), json!({"value":1,"from":"kg","to":"km"}))
            .await
            .is_err()
    );
    holds!(
        good(root, &c("statistics"), json!({"values":[1, 2, 3, 4]})).await,
        "average 2.5",
        "median 2.5"
    );
    holds!(
        good(
            root,
            &c("compare_versions"),
            json!({"versions":["1.10.0","v1.9","1.10.0-beta.1"]})
        )
        .await,
        "v1.9 < 1.10.0-beta.1 < 1.10.0"
    );
    holds!(
        good(
            root,
            &c("version_matches"),
            json!({"range":"^1.2","versions":["1.9.0","2.0.0"]})
        )
        .await,
        "1.9.0: accepted",
        "2.0.0: refused"
    );
    holds!(
        good(
            root,
            &c("contrast"),
            json!({"foreground":"#000","background":"white"})
        )
        .await,
        "21.00:1"
    );
    holds!(
        good(
            root,
            &c("contrast"),
            json!({"foreground":"#999999","background":"#fff"})
        )
        .await,
        "AA (4.5) fails",
        "nearest foreground"
    );
    holds!(
        good(root, &c("color"), json!({"value":"hsl(220, 60%, 50%)"})).await,
        "hex #3366cc",
        "rgb(51, 102, 204)"
    );
    holds!(
        good(
            root,
            &c("subnet"),
            json!({"network":"10.0.1.7/22","address":"10.0.4.1"})
        )
        .await,
        "network 10.0.0.0/22",
        "mask 255.255.252.0",
        "1024 addresses",
        "outside"
    );
    holds!(
        good(root, &c("subnet"), json!({"network":"1.2.3.4/0"})).await,
        "4294967296 addresses"
    );
    assert_eq!(
        good(root, &c("file_mode"), json!({"mode":"755"})).await,
        "rwxr-xr-x"
    );
    assert_eq!(
        good(root, &c("file_mode"), json!({"mode":"-rw-r--r--"})).await,
        "644"
    );
    holds!(
        good(root, &c("percentage"), json!({"old":80,"new":100})).await,
        "+25% change",
        "1.25 times"
    );
    clean(root);
}

#[tokio::test]
async fn system_and_lock_file_tools_answer_locally() {
    let root = scratch();
    let root = root.as_path();
    let s = |action: &str| format!("system_info_{action}");
    let p = |action: &str| format!("package_info_{action}");
    holds!(
        good(
            root,
            &s("programs"),
            json!({"names":["git","surely-not-installed"]})
        )
        .await,
        "surely-not-installed: not installed"
    );
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    holds!(
        good(root, &s("ports"), json!({"ports":[port]})).await,
        "in use"
    );
    lacks!(
        good(root, &s("variables"), json!({"contains":"path"})).await,
        "="
    );
    holds!(
        good(root, &s("machine"), json!({})).await,
        std::env::consts::OS,
        "cores"
    );
    holds!(good(root, &s("search_path"), json!({})).await, "folders");
    let registry = "source = \"registry+https://github.com/rust-lang/crates.io-index\"";
    put(
        root,
        "Cargo.lock",
        format!(
            "version = 4\n[[package]]\nname = \"app\"\nversion = \"0.1.0\"\ndependencies = [\"mid\"]\n[[package]]\nname = \"mid\"\nversion = \"1.0.0\"\n{registry}\ndependencies = [\"leaf 1.0.0\"]\n[[package]]\nname = \"leaf\"\nversion = \"1.0.0\"\n{registry}\n[[package]]\nname = \"leaf\"\nversion = \"2.0.0\"\n{registry}\n"
        ),
    );
    holds!(
        good(root, &p("locked"), json!({"contains":"mid"})).await,
        "1 locked packages",
        "mid 1.0.0"
    );
    holds!(
        good(root, &p("duplicates"), json!({})).await,
        "leaf: 1.0.0, 2.0.0"
    );
    holds!(
        good(root, &p("why"), json!({"name":"leaf"})).await,
        "Needed by mid",
        "app -> mid -> leaf"
    );
    assert!(ask(root, &p("why"), json!({"name":"zzz"})).await.is_err());
    clean(root);
}

#[tokio::test]
async fn requests_reach_this_computer_but_not_the_private_network() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let root = scratch();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut seen = String::new();
        let mut block = [0; 1024];
        while !seen.contains("\"a\":1") {
            let read = socket.read(&mut block).await.unwrap();
            assert_ne!(read, 0, "{seen}");
            seen.push_str(&String::from_utf8_lossy(&block[..read]));
        }
        socket.write_all(b"HTTP/1.1 201 Created\r\ncontent-length: 11\r\nconnection: close\r\n\r\n{\"ok\":true}").await.unwrap();
        seen
    });
    let args = json!({"url":format!("http://127.0.0.1:{port}/x"),"method":"POST","json":{"a":1},"headers":{"x-test":"yes"},"expect_status":201});
    holds!(
        good(&root, "web_inspect_request", args).await,
        "201 in ",
        "\"ok\": true"
    );
    holds!(
        server.await.unwrap(),
        "POST /x",
        "x-test: yes",
        "application/json"
    );
    for (name, url) in [
        ("web_inspect_request", "http://192.168.0.1/"),
        ("web_inspect_request", "http://169.254.169.254/latest"),
        ("web_inspect_metadata", "http://127.0.0.1:1/"),
        ("web_inspect_headers", "file:///etc/passwd"),
    ] {
        assert!(
            ask(&root, name, json!({"url":url})).await.is_err(),
            "{name} {url}"
        );
    }
    clean(&root);
}

#[test]
fn pages_and_feeds_are_read_without_a_browser() {
    assert_eq!(
        net::attribute("<a class=x href='/a&amp;b' data-href=\"no\">", "href").unwrap(),
        "/a&b"
    );
    assert_eq!(net::attribute("<input required>", "required").unwrap(), "");
    assert!(net::attribute("<a data-href=\"x\">", "href").is_none());
    let feed = "<rss><item><title><![CDATA[A & B]]></title><link>https://x.y/1</link><pubDate>Mon</pubDate></item></rss><feed><entry><title>C</title><link href=\"https://x.y/2\"/><updated>2026</updated></entry></feed>";
    assert_eq!(
        net::entries(feed),
        ["Mon | A & B | https://x.y/1", "2026 | C | https://x.y/2"]
    );
}

#[test]
fn every_entry_is_described_and_writes_name_their_files() {
    let mut total = 0;
    for entry in super::all() {
        total += 1;
        assert!(entry.about.ends_with('.'), "{}", entry.name);
        assert_eq!(entry.name, format!("{}_{}", entry.group, entry.action));
    }
    assert!(total >= 150, "{total}");
    assert_eq!(
        super::written_paths("file_change_move", &json!({"path":"a","to":"b"})),
        ["a", "b"]
    );
    assert_eq!(
        super::written_paths("file_change_copy", &json!({"path":"a","to":"b"})),
        ["b"]
    );
    assert_eq!(
        super::written_paths("file_change_zip", &json!({"paths":["a"],"to":"b"})),
        ["b"]
    );
    assert_eq!(
        super::written_paths("file_change_replace_many", &json!({"paths":["a","c"]})),
        ["a", "c"]
    );
    assert_eq!(
        super::written_paths("file_peek_tail", &json!({"path":"a"})),
        Vec::<String>::new()
    );
}
