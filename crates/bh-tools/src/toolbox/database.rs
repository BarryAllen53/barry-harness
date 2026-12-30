use std::{fmt::Write as _, path::Path, time::Duration};

use futures_util::StreamExt as _;
use rusqlite::{Connection, OpenFlags, types::ValueRef};
use serde_json::Value;
use tokio_postgres::{SimpleQueryMessage, config::SslMode};

use super::{Entry, Outcome, Run, ToolContext, clip, failed, invalid, limit, mysql, tool};
use crate::{
    debugger,
    guard::{ToolError, resolve},
    optional_string, relative, string_arg,
};

const TIME_LIMIT: Duration = Duration::from_secs(30);
const CONNECT_LIMIT: Duration = Duration::from_secs(15);
pub(super) const DEFAULT_ROWS: usize = 50;
const KNOWN_OPTIONS: [&str; 5] = [
    "application_name",
    "channel_binding",
    "connect_timeout",
    "options",
    "sslmode",
];
const COLUMNS: &str = "SELECT n.nspname || '.' || c.relname, CASE c.relkind WHEN 'v' THEN 'view' WHEN 'm' THEN 'materialized view' WHEN 'f' THEN 'foreign table' ELSE 'table' END, a.attname || ' ' || format_type(a.atttypid, a.atttypmod) || CASE WHEN a.attnotnull THEN ' not null' ELSE '' END || coalesce(' default ' || pg_get_expr(d.adbin, d.adrelid), '') FROM pg_catalog.pg_attribute a JOIN pg_catalog.pg_class c ON c.oid = a.attrelid JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace LEFT JOIN pg_catalog.pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum WHERE a.attnum > 0 AND NOT a.attisdropped AND c.relkind IN ('r','p','v','m','f') AND n.nspname <> 'information_schema' AND n.nspname !~ '^pg_' ORDER BY 1, a.attnum";
const RULES: &str = "SELECT n.nspname || '.' || c.relname, '', pg_get_constraintdef(r.oid) FROM pg_catalog.pg_constraint r JOIN pg_catalog.pg_class c ON c.oid = r.conrelid JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace WHERE n.nspname <> 'information_schema' AND n.nspname !~ '^pg_' UNION ALL SELECT schemaname || '.' || tablename, '', indexdef FROM pg_catalog.pg_indexes WHERE schemaname <> 'information_schema' AND schemaname !~ '^pg_' ORDER BY 1, 3";

pub(super) const TOOLS: &[Entry] = &[
    tool!(Read "database" "sqlite_schema", "List the tables, columns, indexes, views and triggers of a SQLite file.", "path* s SQLite file; table s Only this table", Run::Local(sqlite_schema)),
    tool!(Read "database" "sqlite_query", "Run one read-only SQL statement on a SQLite file. The file is opened read-only, so nothing can change.", "path* s SQLite file; sql* s One SELECT, WITH, VALUES, EXPLAIN or PRAGMA statement; limit i Most rows, default 50", Run::Local(sqlite_query)),
    tool!(Ask "database" "postgres_schema", "List the tables, columns, keys and indexes of a PostgreSQL database.", "connection s Name of the environment variable or .env entry that holds the connection address, default DATABASE_URL; table s Only tables whose name contains this", Run::Postgres),
    tool!(Ask "database" "postgres_query", "Run one read-only SQL statement on a PostgreSQL database, inside a read-only transaction that is rolled back.", "connection s Name of the environment variable or .env entry that holds the connection address, default DATABASE_URL; sql* s One SELECT, WITH, VALUES, TABLE, SHOW or EXPLAIN statement; limit i Most rows, default 50", Run::Postgres),
    tool!(Ask "database" "mysql_schema", "List the tables, columns and keys of a MySQL or MariaDB database.", "connection s Name of the environment variable or .env entry that holds the mysql:// address, default DATABASE_URL; table s Only tables whose name contains this", Run::Postgres),
    tool!(Ask "database" "mysql_query", "Run one read-only SQL statement on a MySQL or MariaDB database, inside a read-only transaction.", "connection s Name of the environment variable or .env entry that holds the mysql:// address, default DATABASE_URL; sql* s One SELECT, WITH, SHOW, EXPLAIN, DESCRIBE, VALUES or TABLE statement; limit i Most rows, default 50", Run::Postgres),
    tool!(Read "database" "sqlite_diagram", "Draw the tables of a SQLite file and how they refer to each other as a Mermaid diagram.", "path* s SQLite file; table s Only tables whose name contains this", Run::Local(sqlite_diagram)),
    tool!(Ask "database" "server_diagram", "Draw the tables of a PostgreSQL or MySQL database and how they refer to each other as a Mermaid diagram.", "connection s Name of the environment variable or .env entry that holds the connection address, default DATABASE_URL; table s Only tables whose name contains this", Run::Postgres),
    tool!(Ask "debugger" "start", "Start a program under a debugger, run to the first breakpoint, or stop at the start when there are none, and show where it stopped with its variables. JavaScript and TypeScript use Node, Python needs debugpy, Go needs Delve, Dart uses its SDK, compiled programs need lldb-dap or gdb.", "program* s File to run: a script, or a compiled program with debug information; args l Arguments of the program; breakpoints l Places to stop, such as src/app.py:12 or src/app.py:12 if count > 3; wait_ms i Longest wait for the first stop, default 15000; adapter l Command of another debug adapter that speaks DAP; options o Extra launch options of the debug adapter", Run::Local(debugger::start)),
    tool!(Read "debugger" "step", "Move the stopped program on and show where it stops next, with the source, variables and new output.", "action* continue|over|into|out|pause|wait What to do; wait_ms i Longest wait for the next stop, default 15000", Run::Local(debugger::step)),
    tool!(Read "debugger" "inspect", "Show the variables of a stack frame, or open one variable to see what is inside.", "frame i Frame number from the stack, default 0; variable s Variable to open; use / for its parts, such as user/address", Run::Local(debugger::inspect)),
    tool!(Read "debugger" "breakpoints", "Add, remove or list breakpoints while a program is being debugged.", "add l Places to add, such as src/app.py:12 if count > 3; remove l Places to remove, such as src/app.py:12", Run::Local(debugger::breakpoints)),
    tool!(Ask "debugger" "evaluate", "Evaluate an expression in the stopped program. It runs inside the program, so it can change its state.", "expression* s Expression in the language of the program; frame i Frame number from the stack, default 0", Run::Local(debugger::evaluate)),
    tool!(Read "debugger" "stop", "Stop the debugged program and close the debugger.", "", Run::Local(debugger::stop)),
];

pub(super) fn first_word(sql: &str) -> String {
    let mut rest = sql.trim_start();
    loop {
        let after = if let Some(comment) = rest.strip_prefix("--") {
            comment.split_once('\n').map(|(_, after)| after)
        } else if let Some(comment) = rest.strip_prefix("/*") {
            comment.split_once("*/").map(|(_, after)| after)
        } else {
            break;
        };
        rest = after.unwrap_or_default().trim_start();
    }
    rest.trim_start_matches(['(', ' ', '\n', '\t', '\r'])
        .chars()
        .take_while(char::is_ascii_alphabetic)
        .collect::<String>()
        .to_ascii_lowercase()
}

fn reading(args: &Value, allowed: &[&str]) -> Result<String, ToolError> {
    let sql = string_arg(args, "sql")?;
    if allowed.contains(&first_word(&sql).as_str()) {
        return Ok(sql);
    }
    Err(invalid(format!(
        "only statements that read are allowed here: {}",
        allowed.join(", ").to_uppercase()
    )))
}

pub(super) fn table(columns: &[String], rows: &[Vec<String>], more: bool) -> String {
    let mut text = columns.join(" | ");
    text.push('\n');
    for row in rows {
        let row: Vec<String> = row
            .iter()
            .map(|cell| clip(&cell.replace(['\r', '\n'], " ")))
            .collect();
        let _ = writeln!(text, "{}", row.join(" | "));
    }
    let _ = write!(
        text,
        "{} {}{}",
        rows.len(),
        if rows.len() == 1 { "row" } else { "rows" },
        if more { " shown, there are more" } else { "" }
    );
    text
}

fn open(context: &ToolContext<'_>, args: &Value) -> Result<(Connection, String), ToolError> {
    let path = resolve(context.root, &string_arg(args, "path")?)?;
    let name = relative(context.root, &path);
    if !path.is_file() {
        return Err(invalid(format!("{name} does not exist")));
    }
    let connection = Connection::open_with_flags(
        &path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .and_then(|connection| {
        connection.busy_timeout(Duration::from_secs(5))?;
        connection.query_row("SELECT count(*) FROM sqlite_schema", [], |_| Ok(()))?;
        Ok(connection)
    })
    .map_err(|error| failed(format!("{name} cannot be read as SQLite: {error}")))?;
    Ok((connection, name))
}

fn sqlite_schema(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let (connection, name) = open(context, args)?;
    let wanted = optional_string(args, "table")?;
    let wrong = |error: rusqlite::Error| failed(error.to_string());
    let mut statement = connection
        .prepare("SELECT type, tbl_name, sql FROM sqlite_schema WHERE sql IS NOT NULL AND name NOT LIKE 'sqlite_%' ORDER BY tbl_name, type <> 'table', name")
        .map_err(wrong)?;
    let found: Vec<(String, String, String)> = statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .and_then(Iterator::collect)
        .map_err(wrong)?;
    let mut text = String::new();
    for (kind, table, sql) in found {
        if wanted
            .as_ref()
            .is_some_and(|wanted| !wanted.eq_ignore_ascii_case(&table))
        {
            continue;
        }
        let _ = writeln!(text, "{sql};");
        if kind == "table" {
            let quoted = table.replace('"', "\"\"");
            let count = connection
                .query_row(
                    &format!("SELECT count(*) FROM (SELECT 1 FROM \"{quoted}\" LIMIT 1000001)"),
                    [],
                    |row| row.get::<_, i64>(0),
                )
                .unwrap_or_default();
            let shown = if count > 1_000_000 {
                "more than 1000000".to_owned()
            } else {
                count.to_string()
            };
            let _ = writeln!(text, "{table} has {shown} rows.");
        }
    }
    if text.is_empty() {
        return Ok(format!("{name} has no matching tables."));
    }
    Ok(text.trim_end().to_owned())
}

fn cell(value: ValueRef<'_>) -> String {
    match value {
        ValueRef::Null => "NULL".to_owned(),
        ValueRef::Integer(number) => number.to_string(),
        ValueRef::Real(number) => number.to_string(),
        ValueRef::Text(text) => String::from_utf8_lossy(text).into_owned(),
        ValueRef::Blob(bytes) => format!("({} bytes)", bytes.len()),
    }
}

fn sqlite_query(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let sql = reading(args, &["select", "with", "values", "explain", "pragma"])?;
    let most = limit(args, DEFAULT_ROWS)?;
    let (connection, _) = open(context, args)?;
    let interrupt = connection.get_interrupt_handle();
    let (done, finished) = std::sync::mpsc::channel::<()>();
    let cancel = context.cancel.clone();
    std::thread::spawn(move || {
        let deadline = std::time::Instant::now() + TIME_LIMIT;
        while finished.recv_timeout(Duration::from_millis(100))
            == Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        {
            if cancel.is_cancelled() || std::time::Instant::now() >= deadline {
                interrupt.interrupt();
                break;
            }
        }
    });
    let result = (|| -> rusqlite::Result<String> {
        let mut statement = connection.prepare(&sql)?;
        let columns: Vec<String> = statement.column_names().map(str::to_owned).collect();
        let mut rows = Vec::new();
        let mut found = statement.query([])?;
        while let Some(row) = found.next()? {
            if rows.len() == most {
                return Ok(table(&columns, &rows, true));
            }
            rows.push(
                (0..columns.len())
                    .map(|index| row.get_ref(index).map(cell))
                    .collect::<Result<_, _>>()?,
            );
        }
        Ok(table(&columns, &rows, false))
    })();
    drop(done);
    result.map_err(|error| failed(error.to_string()))
}

pub(super) fn stored(root: &Path, name: &str) -> Option<String> {
    if let Ok(value) = std::env::var(name) {
        return Some(value);
    }
    [".env.local", ".env"].iter().find_map(|file| {
        let text = std::fs::read_to_string(root.join(file)).ok()?;
        text.lines().find_map(|line| {
            let line = line.trim();
            let (key, value) = line
                .strip_prefix("export ")
                .unwrap_or(line)
                .split_once('=')?;
            (key.trim() == name).then(|| {
                value
                    .trim()
                    .trim_matches(|quote| quote == '"' || quote == '\'')
                    .to_owned()
            })
        })
    })
}

pub(super) fn address(
    root: &Path,
    args: &Value,
    schemes: &[&str],
) -> Result<(String, reqwest::Url), ToolError> {
    let name = optional_string(args, "connection")?.unwrap_or_else(|| "DATABASE_URL".to_owned());
    if name.contains("://") {
        return Err(invalid(
            "give the name of the variable that holds the address, not the address itself",
        ));
    }
    let address = stored(root, &name).ok_or_else(|| {
        invalid(format!(
            "{name} is not set in the environment, .env.local or .env"
        ))
    })?;
    let address = reqwest::Url::parse(&address)
        .ok()
        .filter(|address| schemes.contains(&address.scheme()))
        .ok_or_else(|| invalid(format!("{name} does not hold a {}:// address", schemes[0])))?;
    Ok((name, address))
}

fn configuration(root: &Path, args: &Value) -> Result<tokio_postgres::Config, ToolError> {
    let (name, mut address) = address(root, args, &["postgres", "postgresql"])?;
    let options: Vec<(String, String)> = address
        .query_pairs()
        .filter(|(key, _)| KNOWN_OPTIONS.contains(&key.as_ref()))
        .map(|(key, value)| {
            let value = match value.as_ref() {
                "verify-full" | "verify-ca" => "require",
                "allow" => "prefer",
                other => other,
            };
            (key.into_owned(), value.to_owned())
        })
        .collect();
    address.set_query(None);
    if !options.is_empty() {
        address.query_pairs_mut().extend_pairs(options);
    }
    let mut config: tokio_postgres::Config = address
        .as_str()
        .parse()
        .map_err(|_| invalid(format!("the address in {name} is not valid")))?;
    config.connect_timeout(CONNECT_LIMIT);
    config.application_name("Barry Harness");
    for host in config.get_hosts() {
        if let tokio_postgres::config::Host::Tcp(host) = host
            && let crate::egress::Verdict::Denied(reason) = crate::egress::check(host)
        {
            return Err(failed(reason));
        }
    }
    Ok(config)
}

fn explained(error: &tokio_postgres::Error) -> ToolError {
    let mut text = error.to_string();
    if let Some(detail) = error.as_db_error() {
        detail.message().clone_into(&mut text);
        if let Some(hint) = detail.hint() {
            let _ = write!(text, " ({hint})");
        }
    } else if let Some(source) = std::error::Error::source(error) {
        let _ = write!(text, ": {source}");
    }
    failed(format!("PostgreSQL: {text}"))
}

async fn connect(config: &tokio_postgres::Config) -> Result<tokio_postgres::Client, ToolError> {
    if config.get_ssl_mode() == SslMode::Disable {
        let (client, connection) = config
            .connect(tokio_postgres::NoTls)
            .await
            .map_err(|error| explained(&error))?;
        tokio::spawn(connection);
        return Ok(client);
    }
    let provider = std::sync::Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let settings = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .and_then(rustls_platform_verifier::BuilderVerifierExt::with_platform_verifier)
        .map_err(|error| failed(error.to_string()))?
        .with_no_client_auth();
    let (client, connection) = config
        .connect(tokio_postgres_rustls::MakeRustlsConnect::new(settings))
        .await
        .map_err(|error| explained(&error))?;
    tokio::spawn(connection);
    Ok(client)
}

async fn read_rows(
    client: &tokio_postgres::Client,
    sql: &str,
    most: usize,
) -> Result<(Vec<String>, Vec<Vec<String>>, bool), tokio_postgres::Error> {
    let stream = client.simple_query_raw(sql).await?;
    let mut stream = std::pin::pin!(stream);
    let mut columns = Vec::new();
    let mut rows = Vec::new();
    while let Some(message) = stream.next().await {
        match message? {
            SimpleQueryMessage::RowDescription(names) => {
                columns = names.iter().map(|name| name.name().to_owned()).collect();
            }
            SimpleQueryMessage::Row(row) => {
                if rows.len() == most {
                    return Ok((columns, rows, true));
                }
                rows.push(
                    (0..row.len())
                        .map(|index| row.get(index).unwrap_or("NULL").to_owned())
                        .collect(),
                );
            }
            _ => {}
        }
    }
    Ok((columns, rows, false))
}

pub(super) async fn server(action: &str, context: &ToolContext<'_>, args: &Value) -> Outcome {
    let work = async {
        match action {
            "mysql_schema" | "mysql_query" => mysql::run(action, context, args).await,
            "server_diagram" => {
                let schemes = ["postgres", "postgresql", "mysql", "mariadb"];
                let (_, address) = address(context.root, args, &schemes)?;
                let (columns, rules, _) = if address.scheme().starts_with("postgres") {
                    postgres_structure(context, args).await?
                } else {
                    mysql::structure(context, args).await?
                };
                let wanted = optional_string(args, "table")?;
                Ok(diagram(&columns, &rules, wanted.as_deref()))
            }
            _ => postgres(action, context, args).await,
        }
    };
    tokio::time::timeout(TIME_LIMIT, work)
        .await
        .map_err(|_| failed("the database did not answer in time"))?
}

async fn postgres_structure(
    context: &ToolContext<'_>,
    args: &Value,
) -> Result<Structure, ToolError> {
    let wrong = |error: tokio_postgres::Error| explained(&error);
    let client = connect(&configuration(context.root, args)?).await?;
    client
        .batch_execute("SET statement_timeout = 25000; BEGIN READ ONLY")
        .await
        .map_err(wrong)?;
    let (_, columns, cut) = read_rows(&client, COLUMNS, 20_000).await.map_err(wrong)?;
    let (_, rules, _) = read_rows(&client, RULES, 20_000).await.map_err(wrong)?;
    Ok((columns, rules, cut))
}

async fn postgres(action: &str, context: &ToolContext<'_>, args: &Value) -> Outcome {
    if action == "postgres_schema" {
        let (columns, rules, cut) = postgres_structure(context, args).await?;
        let wanted = optional_string(args, "table")?;
        return Ok(outline(&columns, &rules, wanted.as_deref(), cut));
    }
    let sql = reading(
        args,
        &["select", "with", "values", "table", "show", "explain"],
    )?;
    let wrong = |error: tokio_postgres::Error| explained(&error);
    let client = connect(&configuration(context.root, args)?).await?;
    client
        .batch_execute("SET statement_timeout = 25000; BEGIN READ ONLY")
        .await
        .map_err(wrong)?;
    client.prepare(&sql).await.map_err(wrong)?;
    let (columns, rows, more) = read_rows(&client, &sql, limit(args, DEFAULT_ROWS)?)
        .await
        .map_err(wrong)?;
    Ok(table(&columns, &rows, more))
}

fn sqlite_diagram(context: &ToolContext<'_>, args: &Value) -> Outcome {
    const FIELDS: &str = "SELECT m.name, m.type, c.name || ' ' || coalesce(nullif(c.type, ''), 'any') FROM sqlite_schema m JOIN pragma_table_info(m.name) c WHERE m.type IN ('table', 'view') AND m.name NOT LIKE 'sqlite_%' ORDER BY m.name, c.cid";
    const LINKS: &str = "SELECT m.name, '', 'FOREIGN KEY (' || f.\"from\" || ') REFERENCES ' || f.\"table\" || '(' || coalesce(f.\"to\", '') || ')' FROM sqlite_schema m JOIN pragma_foreign_key_list(m.name) f WHERE m.type = 'table' UNION ALL SELECT m.name, '', 'PRIMARY KEY (' || group_concat(c.name, ', ') || ')' FROM sqlite_schema m JOIN pragma_table_info(m.name) c WHERE m.type = 'table' AND c.pk > 0 GROUP BY m.name";
    let (connection, _) = open(context, args)?;
    let read = |sql: &str| -> rusqlite::Result<Vec<Vec<String>>> {
        connection
            .prepare(sql)?
            .query_map([], |row| Ok(vec![row.get(0)?, row.get(1)?, row.get(2)?]))?
            .collect()
    };
    let wrong = |error: rusqlite::Error| failed(error.to_string());
    let columns = read(FIELDS).map_err(wrong)?;
    let links = read(LINKS).map_err(wrong)?;
    Ok(diagram(
        &columns,
        &links,
        optional_string(args, "table")?.as_deref(),
    ))
}

fn diagram(columns: &[Vec<String>], rules: &[Vec<String>], wanted: Option<&str>) -> String {
    let word = |text: &str| -> String {
        text.trim_matches(['"', '`'])
            .chars()
            .map(|c| {
                if c.is_alphanumeric() || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect()
    };
    let shown = |table: &str| wanted.is_none_or(|wanted| table.contains(wanted));
    let link = super::fixed(r"(?i)FOREIGN KEY \(([^)]*)\) REFERENCES ([^\s(]+)");
    let inside = |rule: &str, name: &str| {
        rule.split_once('(')
            .and_then(|(_, rest)| rest.split_once(')'))
            .is_some_and(|(names, _)| names.split(',').any(|item| word(item.trim()) == word(name)))
    };
    let mut text = "```mermaid\nerDiagram\n".to_owned();
    let mut last = None;
    for row in columns.iter().filter(|row| shown(&row[0])) {
        if last != Some(&row[0]) {
            if last.is_some() {
                text.push_str("  }\n");
            }
            let _ = writeln!(text, "  {} {{", word(&row[0]));
            last = Some(&row[0]);
        }
        let (name, kind) = row[2].split_once(' ').unwrap_or((&row[2], "any"));
        let kind = kind.split(" not null").next().unwrap_or(kind);
        let kind = kind.split(" default ").next().unwrap_or(kind);
        let own = || rules.iter().filter(|rule| rule[0] == row[0]);
        let key = own().any(|rule| rule[2].starts_with("PRIMARY KEY") && inside(&rule[2], name));
        let far = own().any(|rule| rule[2].starts_with("FOREIGN KEY") && inside(&rule[2], name));
        let mark = match (key, far) {
            (true, true) => " PK, FK",
            (true, false) => " PK",
            (false, true) => " FK",
            (false, false) => "",
        };
        let _ = writeln!(text, "    {} {}{mark}", word(kind), word(name));
    }
    if last.is_none() {
        return "There are no matching tables.".to_owned();
    }
    text.push_str("  }\n");
    for rule in rules.iter().filter(|rule| shown(&rule[0])) {
        if let Some(found) = link.captures(&rule[2]) {
            let home = rule[0].rsplit_once('.').map(|(schema, _)| schema);
            let far = &found[2];
            let far = match home {
                Some(schema) if !far.contains('.') => format!("{schema}.{far}"),
                _ => far.to_owned(),
            };
            let _ = writeln!(
                text,
                "  {} ||--o{{ {} : \"{}\"",
                word(&far),
                word(&rule[0]),
                found[1].replace('"', "")
            );
        }
    }
    text + "```"
}

pub(super) type Structure = (Vec<Vec<String>>, Vec<Vec<String>>, bool);

pub(super) fn outline(
    columns: &[Vec<String>],
    rules: &[Vec<String>],
    wanted: Option<&str>,
    cut: bool,
) -> String {
    let mut text = String::new();
    let mut last = "";
    for (index, row) in columns.iter().enumerate() {
        let [table, kind, column] = row.as_slice() else {
            continue;
        };
        if wanted.is_some_and(|wanted| !table.contains(wanted)) {
            continue;
        }
        if table != last {
            let _ = writeln!(text, "{kind} {table}");
            last = table;
        }
        let _ = writeln!(text, "  {column}");
        if columns.get(index + 1).is_none_or(|next| next[0] != *table) {
            for rule in rules.iter().filter(|rule| rule[0] == *table) {
                let _ = writeln!(text, "  {}", rule[2]);
            }
        }
    }
    if text.is_empty() {
        text.push_str("There are no matching tables.");
    }
    if cut {
        text.push_str("The list was cut; name a table to see the rest.");
    }
    text.trim_end().to_owned()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{configuration, diagram, first_word, outline};
    use crate::tests::{context, scratch};

    #[test]
    fn the_first_word_is_found_behind_comments_and_brackets() {
        assert_eq!(first_word("-- note\n /* x */ (SELECT 1)"), "select");
        assert_eq!(first_word("DROP TABLE a"), "drop");
        assert_eq!(first_word("/* open"), "");
    }

    #[tokio::test]
    async fn a_sqlite_file_is_read_and_never_changed() {
        let root = scratch();
        let connection = rusqlite::Connection::open(root.join("shop.db")).unwrap();
        connection
            .execute_batch("CREATE TABLE item(id INTEGER PRIMARY KEY, name TEXT NOT NULL, photo BLOB); CREATE INDEX by_name ON item(name); INSERT INTO item(name, photo) VALUES('pen', x'0102'), ('cup', NULL), ('hat', NULL);")
            .unwrap();
        drop(connection);
        let ctx = context(&root);
        let run = async |name: &str, args: serde_json::Value| {
            crate::execute(name, &args.to_string(), &ctx).await
        };
        let schema = run("database_sqlite_schema", json!({"path":"shop.db"})).await;
        assert!(
            schema.content.contains("item has 3 rows") && schema.content.contains("by_name"),
            "{}",
            schema.content
        );
        let query = |sql: &str| json!({"path":"shop.db","sql":sql,"limit":2});
        let rows = run(
            "database_sqlite_query",
            query("SELECT id, name, photo FROM item ORDER BY id"),
        )
        .await;
        assert_eq!(
            rows.content,
            "id | name | photo\n1 | pen | (2 bytes)\n2 | cup | NULL\n2 rows shown, there are more"
        );
        for sql in [
            "DELETE FROM item",
            "ATTACH 'other.db' AS other",
            "WITH gone AS (SELECT 1) DELETE FROM item",
            "SELECT 1; DELETE FROM item",
        ] {
            run("database_sqlite_query", query(sql)).await;
        }
        let count = run(
            "database_sqlite_query",
            query("SELECT count(*) AS n FROM item"),
        )
        .await;
        assert_eq!(count.content, "n\n3\n1 row");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn the_postgres_address_comes_from_the_project_and_loses_foreign_options() {
        let root = scratch();
        std::fs::write(
            root.join(".env"),
            "OTHER=1\nexport BH_TEST_DB=\"postgresql://me:s%40cret@db.example.com:6543/shop?schema=public&sslmode=verify-full\"\nBH_TEST_WRONG=mysql://x\n",
        )
        .unwrap();
        let config = configuration(&root, &json!({"connection":"BH_TEST_DB"})).unwrap();
        assert_eq!(config.get_password(), Some("s@cret".as_bytes()));
        assert_eq!(config.get_dbname(), Some("shop"));
        assert_eq!(config.get_ports(), [6543]);
        for wrong in ["BH_TEST_WRONG", "BH_TEST_MISSING", "postgres://a:b@c/d"] {
            let error = configuration(&root, &json!({"connection":wrong})).unwrap_err();
            assert!(!error.message.contains("a:b"), "{}", error.message);
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_diagram_marks_keys_and_links() {
        let row = |cells: [&str; 3]| cells.map(str::to_owned).to_vec();
        let columns = [
            row(["public.a", "table", "id integer not null default 1"]),
            row(["public.a", "table", "b_id character varying(9)"]),
            row(["public.b", "table", "id integer"]),
        ];
        let rules = [
            row(["public.a", "", "PRIMARY KEY (id)"]),
            row([
                "public.a",
                "",
                "FOREIGN KEY (b_id) REFERENCES b(id) ON DELETE CASCADE",
            ]),
        ];
        assert_eq!(
            diagram(&columns, &rules, None),
            "```mermaid\nerDiagram\n  public_a {\n    integer id PK\n    character_varying_9_ b_id FK\n  }\n  public_b {\n    integer id\n  }\n  public_b ||--o{ public_a : \"b_id\"\n```"
        );
    }

    #[test]
    fn a_postgres_outline_groups_columns_and_rules_by_table() {
        let row = |cells: [&str; 3]| cells.map(str::to_owned).to_vec();
        let columns = [
            row(["public.a", "table", "id integer not null"]),
            row(["public.a", "table", "b_id integer"]),
            row(["public.b", "view", "id integer"]),
        ];
        let rules = [row(["public.a", "", "PRIMARY KEY (id)"])];
        assert_eq!(
            outline(&columns, &rules, None, false),
            "table public.a\n  id integer not null\n  b_id integer\n  PRIMARY KEY (id)\nview public.b\n  id integer"
        );
        assert_eq!(
            outline(&columns, &rules, Some("public.b"), false),
            "view public.b\n  id integer"
        );
    }
}
