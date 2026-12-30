use serde_json::Value;

use super::{
    Entry, Outcome, Run, ToolContext, clip, each_text, extension, fixed, is_lock_or_generated,
    limit, report, tool,
};

const FIELDS: &str = "path s Folder or file to scan, default the whole project; glob s Limit to file names such as *.ts; limit i Most rows to return, default 100";
const JS: &str = "js jsx mjs cjs ts tsx mts cts vue svelte";
const CODE: &str = "rs py js jsx mjs cjs ts tsx mts cts vue svelte go java kt cs php rb c h cc cpp hpp swift dart scala sh ps1";

type Rule = (&'static str, &'static str, &'static str);

pub(super) const TOOLS: &[Entry] = &[
    tool!(Read "code_scan" "todos", "List TODO, FIXME, HACK and XXX notes with file and line.", FIELDS, Run::Local(todos)),
    tool!(Read "code_scan" "secrets", "Find hard-coded keys, tokens, passwords and private keys. Values are hidden in the result.", FIELDS, Run::Local(secrets)),
    tool!(Read "code_scan" "conflict_markers", "Find leftover merge conflict markers.", FIELDS, Run::Local(conflicts)),
    tool!(Read "code_scan" "hidden_characters", "Find invisible, bidirectional and look-alike characters that make code read differently from what runs.", FIELDS, Run::Local(hidden)),
    tool!(Read "code_scan" "debug_leftovers", "Find console.log, dbg!, debugger, breakpoint and similar leftovers.", FIELDS, Run::Local(debug)),
    tool!(Read "code_scan" "swallowed_errors", "Find empty catch blocks, bare except and ignored results.", FIELDS, Run::Local(swallowed)),
    tool!(Read "code_scan" "unsafe_calls", "Find eval, shell execution, unsafe deserialization and raw HTML injection points.", FIELDS, Run::Local(dangerous)),
    tool!(Read "code_scan" "sql_injection", "Find SQL built by joining or formatting strings.", FIELDS, Run::Local(sql)),
    tool!(Read "code_scan" "slow_patterns", "Find regular expressions with nested repetition that can hang on crafted input.", FIELDS, Run::Local(slow)),
    tool!(Read "code_scan" "weak_crypto", "Find MD5, SHA-1, DES, ECB and predictable randomness.", FIELDS, Run::Local(crypto)),
    tool!(Read "code_scan" "insecure_transport", "Find disabled certificate checks, plain http addresses and open CORS.", FIELDS, Run::Local(transport)),
    tool!(Read "code_scan" "suppressed_warnings", "List lint, type and warning suppressions.", FIELDS, Run::Local(suppressed)),
    tool!(Read "code_scan" "type_escapes", "Find any casts, non-null assertions, unwrap and expect calls.", FIELDS, Run::Local(escapes)),
    tool!(Read "code_scan" "machine_paths", "Find absolute paths, home folders and localhost ports tied to one computer.", FIELDS, Run::Local(machine)),
    tool!(Read "code_scan" "skipped_tests", "Find skipped, ignored and focused tests.", FIELDS, Run::Local(skipped)),
    tool!(Read "code_scan" "commented_code", "Find blocks of code that were commented out.", FIELDS, Run::Local(commented)),
    tool!(Read "code_scan" "fixed_waits", "Find sleeps and fixed delays, a common cause of flaky tests and slow code.", FIELDS, Run::Local(waits)),
];

fn lines(context: &ToolContext<'_>, args: &Value, what: &str, rules: &[Rule]) -> Outcome {
    let rules: Vec<_> = rules
        .iter()
        .map(|(label, pattern, kinds)| (*label, fixed(pattern), *kinds))
        .collect();
    let mut rows = Vec::new();
    each_text(context, args, |path, name, text| {
        if is_lock_or_generated(name) {
            return;
        }
        let kind = extension(path);
        let active: Vec<_> = rules
            .iter()
            .filter(|rule| rule.2.is_empty() || rule.2.split(' ').any(|item| item == kind))
            .collect();
        if active.is_empty() {
            return;
        }
        for (index, line) in text.lines().enumerate() {
            if let Some(rule) = active.iter().find(|rule| rule.1.is_match(line)) {
                rows.push(format!("{name}:{} [{}] {}", index + 1, rule.0, clip(line)));
            }
        }
    })?;
    Ok(report(what, &rows, limit(args, 100)?))
}

fn todos(context: &ToolContext<'_>, args: &Value) -> Outcome {
    lines(
        context,
        args,
        "notes",
        &[
            ("fixme", r"\bFIXME\b", ""),
            ("todo", r"\bTODO\b", ""),
            ("hack", r"\b(HACK|XXX)\b", ""),
        ],
    )
}

fn secrets(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let rules = [
        ("private key", r"-----BEGIN [A-Z ]*PRIVATE KEY-{5}"),
        ("AWS key", r"\b(AKIA|ASIA)[0-9A-Z]{16}\b"),
        ("GitHub token", r"\b(gh[pousr]_[A-Za-z0-9]{30,}|github_pat_[A-Za-z0-9_]{40,})"),
        ("Slack token", r"\bxox[abprs]-[A-Za-z0-9-]{10,}"),
        ("Google key", r"\bAIza[0-9A-Za-z_-]{35}"),
        ("API key", r"\bsk-[A-Za-z0-9_-]{20,}"),
        ("Stripe key", r"\b[rs]k_live_[0-9A-Za-z]{16,}"),
        ("signed token", r"\beyJ[A-Za-z0-9_-]{10,}\.eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}"),
        ("address with password", r"\b[a-z][a-z0-9+]*://[^\s/:@]+:[^\s/@{}$<]{4,}@"),
        (
            "named secret",
            r#"(?i)\b[\w-]*(password|passwd|secret|api_?key|access_?token|auth_?token)[\w-]*["']?\s*[:=]\s*["'][^"'\s{}$<>]{8,}["']"#,
        ),
    ]
    .map(|(label, pattern)| (label, fixed(pattern)));
    let mut rows = Vec::new();
    each_text(context, args, |_, name, text| {
        if is_lock_or_generated(name) {
            return;
        }
        for (index, line) in text.lines().enumerate() {
            for (label, pattern) in &rules {
                if let Some(found) = pattern.find(line) {
                    let shown: String = found.as_str().chars().take(4).collect();
                    rows.push(format!("{name}:{} [{label}] {shown}… (hidden)", index + 1));
                    break;
                }
            }
        }
    })?;
    Ok(report("possible secrets", &rows, limit(args, 100)?))
}

fn conflicts(context: &ToolContext<'_>, args: &Value) -> Outcome {
    lines(
        context,
        args,
        "conflict markers",
        &[("marker", r"^(<{7}|>{7}|\|{7})( |$)", "")],
    )
}

fn hidden(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let mut rows = Vec::new();
    each_text(context, args, |path, name, text| {
        let code = CODE.split(' ').any(|kind| kind == extension(path));
        for (index, line) in text.lines().enumerate() {
            let line = if index == 0 {
                line.trim_start_matches('\u{feff}')
            } else {
                line
            };
            let mut found: Vec<String> = line
                .chars()
                .filter(|c| {
                    matches!(*c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}' | '\u{00ad}' | '\u{e0000}'..='\u{e007f}')
                })
                .map(|c| format!("U+{:04X}", u32::from(c)))
                .collect();
            found.dedup();
            if !found.is_empty() {
                rows.push(format!(
                    "{name}:{} [invisible] {}",
                    index + 1,
                    found.join(" ")
                ));
            }
            if code && let Some(word) = mixed_script(line) {
                rows.push(format!("{name}:{} [look-alike] {word}", index + 1));
            }
        }
    })?;
    Ok(report("hidden characters", &rows, limit(args, 100)?))
}

fn mixed_script(line: &str) -> Option<&str> {
    line.split(|c: char| !c.is_alphanumeric() && c != '_')
        .find(|word| {
            word.chars().any(|c| c.is_ascii_alphabetic())
                && word
                    .chars()
                    .any(|c| matches!(c, '\u{0370}'..='\u{03ff}' | '\u{0400}'..='\u{04ff}'))
        })
}

fn debug(context: &ToolContext<'_>, args: &Value) -> Outcome {
    lines(
        context,
        args,
        "debug leftovers",
        &[
            ("console", r"\bconsole\.(log|debug|trace|dir|table)\(", JS),
            ("debugger", r"^\s*debugger;?\s*$", JS),
            ("alert", r"(^|[^.\w])alert\(", JS),
            ("dbg", r"\b(dbg|todo|unimplemented)!\(", "rs"),
            (
                "print",
                r"^\s*(breakpoint\(\)|(import )?i?pdb\b|pprint\()",
                "py",
            ),
            ("dump", r"\b(var_dump|print_r|dd)\(", "php"),
            ("println", r"\bSystem\.out\.print", "java kt"),
        ],
    )
}

fn swallowed(context: &ToolContext<'_>, args: &Value) -> Outcome {
    lines(
        context,
        args,
        "swallowed errors",
        &[
            (
                "empty catch",
                r"\bcatch\s*(\([^)]*\))?\s*\{\s*\}",
                "js jsx mjs cjs ts tsx mts cts vue svelte java kt cs php cpp swift dart",
            ),
            (
                "empty handler",
                r"\.catch\(\s*(\(\s*\w*\s*\)|\w+)\s*=>\s*(\{\s*\}|null|undefined)\s*\)",
                JS,
            ),
            (
                "bare except",
                r"^\s*except\s*(Exception|BaseException)?\s*:\s*(pass)?\s*$",
                "py",
            ),
            (
                "ignored result",
                r"\blet _ = .*\)(\?|\.await)?;\s*$|\.ok\(\);\s*$",
                "rs",
            ),
            ("ignored error", r"^\s*(\w+, )?_ :?= .*\(", "go"),
        ],
    )
}

fn dangerous(context: &ToolContext<'_>, args: &Value) -> Outcome {
    lines(
        context,
        args,
        "risky calls",
        &[
            (
                "eval",
                r"(^|[^.\w])(eval|new Function)\s*\(",
                "js jsx mjs cjs ts tsx mts cts vue svelte py php rb",
            ),
            (
                "raw HTML",
                r"\.(innerHTML|outerHTML)\s*=|dangerouslySetInnerHTML|insertAdjacentHTML\(|document\.write\(|v-html=|\{@html",
                JS,
            ),
            ("shell", r"\bchild_process\b.*\bexec\b|\bexecSync\(", JS),
            ("shell", r"shell\s*=\s*True|\bos\.(system|popen)\(", "py"),
            (
                "deserialization",
                r"\b(c?pickle|marshal|shelve)\.loads?\(|yaml\.load\((?:[^)]*)\)",
                "py",
            ),
            (
                "deserialization",
                r"\bunserialize\(|\b(shell_exec|passthru|system)\(",
                "php",
            ),
            ("unsafe", r"\bunsafe\s*(\{|fn|impl)", "rs"),
            (
                "unbounded copy",
                r"\b(strcpy|strcat|sprintf|gets)\s*\(",
                "c h cc cpp hpp",
            ),
            (
                "deserialization",
                r"\b(ObjectInputStream|BinaryFormatter|Runtime\.getRuntime\(\)\.exec)\b",
                "java kt cs",
            ),
        ],
    )
}

fn sql(context: &ToolContext<'_>, args: &Value) -> Outcome {
    lines(
        context,
        args,
        "queries built from strings",
        &[
            (
                "template",
                r"(?i)`[^`]*\b(select\b.+\bfrom|insert\s+into|update\b.+\bset|delete\s+from)\b[^`]*\$\{",
                JS,
            ),
            (
                "joined",
                r#"(?i)["'][^"']*\b(select\b.+\bfrom|insert\s+into|update\b.+\bset|delete\s+from)\b[^"']*["']\s*(\+|\.\s*\$|%\s*[\w(])"#,
                CODE,
            ),
            (
                "formatted",
                r#"(?i)\bf["'][^"']*\b(select\b.+\bfrom|insert\s+into|update\b.+\bset|delete\s+from)\b[^"']*\{"#,
                "py",
            ),
            (
                "formatted",
                r#"(?i)format!\(\s*"[^"]*\b(select\b.+\bfrom|insert\s+into|update\b.+\bset|delete\s+from)\b[^"]*\{"#,
                "rs",
            ),
            (
                "formatted",
                r#"(?i)(Sprintf|String\.format)\(\s*"[^"]*\b(select\b.+\bfrom|insert\s+into|update\b.+\bset|delete\s+from)\b"#,
                "go java kt cs",
            ),
        ],
    )
}

fn slow(context: &ToolContext<'_>, args: &Value) -> Outcome {
    lines(
        context,
        args,
        "patterns with nested repetition",
        &[(
            "nested repetition",
            r"\((\?:)?(\\?[\w.\]\[^-]+)[+*]\)[+*]|\(\.\*\)[+*]|\((\?:)?[^()|]*[+*]\|[^()]*\)[+*]",
            "js jsx mjs cjs ts tsx mts cts vue svelte py java kt cs php rb",
        )],
    )
}

fn crypto(context: &ToolContext<'_>, args: &Value) -> Outcome {
    lines(
        context,
        args,
        "weak cryptography uses",
        &[
            (
                "weak hash",
                r#"(?i)createHash\(\s*["'](md5|sha1)["']|hashlib\.(md5|sha1)\(|\b(md5|sha1)\(|MessageDigest\.getInstance\(\s*"(MD5|SHA-?1)"|\b(Md5|Sha1)::(new|digest)"#,
                CODE,
            ),
            (
                "weak cipher",
                r"(?i)\b(des|rc4|3des|tripledes)\b.*(cipher|encrypt)|\bECB\b",
                CODE,
            ),
            (
                "predictable random",
                r"(?i)(token|secret|password|session|nonce|salt|otp).*(Math\.random|random\.(random|randint|choice)|\brand\(\))",
                CODE,
            ),
        ],
    )
}

fn transport(context: &ToolContext<'_>, args: &Value) -> Outcome {
    lines(
        context,
        args,
        "insecure connections",
        &[
            (
                "certificate check off",
                r"(?i)rejectUnauthorized\s*:\s*false|NODE_TLS_REJECT_UNAUTHORIZED|verify\s*=\s*False|danger_accept_invalid|InsecureSkipVerify\s*:\s*true|CURLOPT_SSL_VERIFYPEER\s*,\s*(0|false)",
                CODE,
            ),
            (
                "open CORS",
                r#"(?i)Access-Control-Allow-Origin["']?\s*[,:]\s*["']\*|allow_origins\s*=\s*\[\s*["']\*"#,
                "",
            ),
            (
                "plain http",
                r#"["']http://[a-z0-9.-]+\.(com|net|org|io|dev|app|co)\b"#,
                CODE,
            ),
        ],
    )
}

fn suppressed(context: &ToolContext<'_>, args: &Value) -> Outcome {
    lines(
        context,
        args,
        "suppressions",
        &[
            (
                "lint",
                r"eslint-disable|biome-ignore|stylelint-disable|prettier-ignore",
                "",
            ),
            ("type", r"@ts-(ignore|nocheck|expect-error)", JS),
            (
                "python",
                r"#\s*(noqa|type:\s*ignore|pylint:\s*disable|pragma:\s*no cover)",
                "py",
            ),
            ("rust", r"#!?\[(allow|expect)\(", "rs"),
            ("java", r"@Suppress(Warnings)?\b", "java kt"),
            (
                "other",
                r"//\s*nolint|#pragma warning disable|phpcs:ignore|NOSONAR",
                CODE,
            ),
        ],
    )
}

fn escapes(context: &ToolContext<'_>, args: &Value) -> Outcome {
    lines(
        context,
        args,
        "type escapes",
        &[
            ("any", r"(:|\bas|<)\s*any\b", "ts tsx mts cts vue svelte"),
            (
                "double cast",
                r"\bas unknown as\b",
                "ts tsx mts cts vue svelte",
            ),
            ("non-null", r"[\w)\]]!(\.|;|\)|,|\[)", "ts tsx mts cts"),
            ("unwrap", r"\.(unwrap|expect)\(", "rs"),
            ("force", r"!!\.?|\bas!\s", "kt swift"),
            ("cast", r"\bcast\(|: Any\b", "py"),
        ],
    )
}

fn machine(context: &ToolContext<'_>, args: &Value) -> Outcome {
    lines(
        context,
        args,
        "machine-specific values",
        &[
            (
                "Windows path",
                r"(?i)\b[a-z]:(\\\\?|/)(users|program files|projects|dev)\b",
                "",
            ),
            ("home folder", r"(^|[^\w.])/(home|Users)/[\w.-]+", ""),
            (
                "local address",
                r"\b(localhost|127\.0\.0\.1|0\.0\.0\.0):\d{2,5}\b",
                "",
            ),
            (
                "private address",
                r"\b(10\.\d{1,3}|192\.168|172\.(1[6-9]|2\d|3[01]))\.\d{1,3}\.\d{1,3}\b",
                "",
            ),
        ],
    )
}

fn skipped(context: &ToolContext<'_>, args: &Value) -> Outcome {
    lines(
        context,
        args,
        "skipped or focused tests",
        &[
            (
                "focused",
                r"\b(describe|it|test|context)\.only\(|\b(fdescribe|fit)\(",
                JS,
            ),
            (
                "skipped",
                r"\b(describe|it|test|context)\.(skip|todo)\(|\b(xdescribe|xit|xtest)\(",
                JS,
            ),
            (
                "skipped",
                r"@pytest\.mark\.(skip|xfail)|@unittest\.skip|pytest\.skip\(",
                "py",
            ),
            ("ignored", r"#\[ignore", "rs"),
            ("skipped", r"\bt\.Skip(f|Now)?\(", "go"),
            (
                "disabled",
                r"@(Disabled|Ignore)\b|\[(Ignore|Fact\(Skip)",
                "java kt cs",
            ),
        ],
    )
}

fn waits(context: &ToolContext<'_>, args: &Value) -> Outcome {
    lines(
        context,
        args,
        "fixed waits",
        &[
            (
                "sleep",
                r"\b(thread::sleep|time::sleep|time\.sleep|Thread\.sleep|Task\.Delay|time\.Sleep|usleep|sleep)\(",
                CODE,
            ),
            ("sleep", r"(?i)^\s*(start-sleep|sleep)\s+", "sh ps1"),
            (
                "timer",
                r"\bwaitForTimeout\(|setTimeout\([^,]+,\s*\d{3,}\s*\)|\bcy\.wait\(\d+",
                JS,
            ),
        ],
    )
}

fn commented(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let slash = fixed(
        r"^\s*//+\s*(.*[;{}]\s*$|(let|const|var|fn|function|return|if|for|import|use|pub)\b.*[=({;])",
    );
    let hash = fixed(
        r"^\s*#\s*((def|class|return|import|from|if|for|while|print)\b.*[:(=]|\w+(\.\w+)*\s*=\s*\S+|\w+(\.\w+)*\(.*\)\s*$)",
    );
    let mut rows = Vec::new();
    each_text(context, args, |path, name, text| {
        let kind = extension(path);
        let pattern = if matches!(kind.as_str(), "py" | "rb" | "sh") {
            &hash
        } else if CODE.split(' ').any(|item| item == kind) {
            &slash
        } else {
            return;
        };
        let mut start = 0;
        let mut size = 0;
        let mut first = "";
        for (index, line) in text.lines().chain([""]).enumerate() {
            if pattern.is_match(line) {
                if size == 0 {
                    start = index + 1;
                    first = line;
                }
                size += 1;
            } else {
                if size >= 2 {
                    rows.push(format!(
                        "{name}:{start}-{} {}",
                        start + size - 1,
                        clip(first)
                    ));
                }
                size = 0;
            }
        }
    })?;
    Ok(report("commented-out blocks", &rows, limit(args, 100)?))
}
