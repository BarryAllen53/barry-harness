use std::path::Path;

use mysql_async::{Conn, Opts, OptsBuilder, SslOpts, Value as Cell, prelude::Queryable as _};
use serde_json::Value;

use super::{
    Outcome, ToolContext, ToolError,
    database::{self, DEFAULT_ROWS, address, first_word, outline, table},
    failed, invalid, limit,
};
use crate::{optional_string, string_arg};

const COLUMNS: &str = "SELECT c.TABLE_NAME, IF(t.TABLE_TYPE = 'VIEW', 'view', 'table'), CONCAT(c.COLUMN_NAME, ' ', c.COLUMN_TYPE, IF(c.IS_NULLABLE = 'NO', ' not null', ''), IF(c.EXTRA <> '', CONCAT(' ', c.EXTRA), '')) FROM information_schema.COLUMNS c JOIN information_schema.TABLES t ON t.TABLE_SCHEMA = c.TABLE_SCHEMA AND t.TABLE_NAME = c.TABLE_NAME WHERE c.TABLE_SCHEMA = DATABASE() ORDER BY c.TABLE_NAME, c.ORDINAL_POSITION";
const RULES: &str = "SELECT TABLE_NAME, '', CONCAT(IF(REFERENCED_TABLE_NAME IS NULL, IF(CONSTRAINT_NAME = 'PRIMARY', 'PRIMARY KEY (', 'UNIQUE ('), 'FOREIGN KEY ('), GROUP_CONCAT(COLUMN_NAME ORDER BY ORDINAL_POSITION SEPARATOR ', '), ')', IF(REFERENCED_TABLE_NAME IS NULL, '', CONCAT(' REFERENCES ', REFERENCED_TABLE_NAME, '(', GROUP_CONCAT(REFERENCED_COLUMN_NAME ORDER BY ORDINAL_POSITION SEPARATOR ', '), ')'))) FROM information_schema.KEY_COLUMN_USAGE WHERE TABLE_SCHEMA = DATABASE() GROUP BY TABLE_NAME, CONSTRAINT_NAME, REFERENCED_TABLE_NAME ORDER BY 1, 3";

fn options(root: &Path, args: &Value) -> Result<Opts, ToolError> {
    let (name, mut address) = address(root, args, &["mysql", "mariadb"])?;
    let mode = address
        .query_pairs()
        .find(|(key, _)| matches!(key.as_ref(), "ssl-mode" | "sslmode" | "ssl"))
        .map(|(_, value)| value.to_ascii_lowercase());
    address.set_query(None);
    let text = address.as_str().replacen("mariadb://", "mysql://", 1);
    let found = Opts::from_url(&text)
        .map_err(|_| invalid(format!("the address in {name} is not valid")))?;
    let host = found.ip_or_hostname().to_owned();
    if let crate::egress::Verdict::Denied(reason) = crate::egress::check(&host) {
        return Err(failed(reason));
    }
    let near = host == "localhost"
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|address| address.is_loopback());
    let plain = match mode.as_deref() {
        Some("disabled" | "disable" | "false" | "0") => true,
        Some(_) => false,
        None => near,
    };
    Ok(OptsBuilder::from_opts(found)
        .prefer_socket(false)
        .ssl_opts((!plain).then(SslOpts::default))
        .into())
}

fn explained(error: &mysql_async::Error) -> ToolError {
    let mut text = match error {
        mysql_async::Error::Server(error) => error.message.clone(),
        other => other.to_string(),
    };
    if matches!(
        error,
        mysql_async::Error::Driver(mysql_async::DriverError::NoClientSslFlagFromServer)
    ) {
        text.push_str(". Add ?ssl-mode=DISABLED to the address only if the network is trusted");
    }
    failed(format!("MySQL: {text}"))
}

fn cell(value: Option<&Cell>) -> String {
    match value {
        None | Some(Cell::NULL) => "NULL".to_owned(),
        Some(Cell::Bytes(bytes)) => match std::str::from_utf8(bytes) {
            Ok(text) => text.to_owned(),
            Err(_) => format!("({} bytes)", bytes.len()),
        },
        Some(value) => value.as_sql(true).trim_matches('\'').to_owned(),
    }
}

type Rows = (Vec<String>, Vec<Vec<String>>, bool);

async fn read(connection: &mut Conn, sql: &str, most: usize) -> Result<Rows, mysql_async::Error> {
    let mut result = connection.exec_iter(sql, ()).await?;
    let columns = result
        .columns_ref()
        .iter()
        .map(|column| column.name_str().into_owned())
        .collect();
    let mut rows = Vec::new();
    while let Some(row) = result.next().await? {
        if rows.len() == most {
            return Ok((columns, rows, true));
        }
        rows.push(
            (0..row.len())
                .map(|index| cell(row.as_ref(index)))
                .collect(),
        );
    }
    Ok((columns, rows, false))
}

fn reading(args: &Value) -> Result<String, ToolError> {
    let sql = string_arg(args, "sql")?;
    let word = first_word(&sql);
    let known = [
        "select", "with", "show", "explain", "describe", "desc", "values", "table",
    ];
    if !known.contains(&word.as_str()) {
        return Err(invalid(format!(
            "only statements that read are allowed here: {}",
            known.join(", ").to_uppercase()
        )));
    }
    if super::fixed(r"(?i)\binto\s+(@|outfile|dumpfile)").is_match(&sql) {
        return Err(invalid(
            "SELECT INTO writes on the server, so it is not allowed here",
        ));
    }
    Ok(sql)
}

pub(super) async fn structure(
    context: &ToolContext<'_>,
    args: &Value,
) -> Result<database::Structure, ToolError> {
    let wrong = |error: mysql_async::Error| explained(&error);
    let mut connection = Conn::new(options(context.root, args)?)
        .await
        .map_err(wrong)?;
    let (_, columns, cut) = read(&mut connection, COLUMNS, 20_000)
        .await
        .map_err(wrong)?;
    let (_, rules, _) = read(&mut connection, RULES, 20_000).await.map_err(wrong)?;
    Ok((columns, rules, cut))
}

pub(super) async fn run(action: &str, context: &ToolContext<'_>, args: &Value) -> Outcome {
    if action == "mysql_schema" {
        let (columns, rules, cut) = structure(context, args).await?;
        let wanted = optional_string(args, "table")?;
        return Ok(outline(&columns, &rules, wanted.as_deref(), cut));
    }
    let sql = reading(args)?;
    let wrong = |error: mysql_async::Error| explained(&error);
    let mut connection = Conn::new(options(context.root, args)?)
        .await
        .map_err(wrong)?;
    connection
        .query_drop("START TRANSACTION READ ONLY")
        .await
        .map_err(wrong)?;
    let (columns, rows, more) = read(&mut connection, &sql, limit(args, DEFAULT_ROWS)?)
        .await
        .map_err(wrong)?;
    Ok(table(&columns, &rows, more))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{options, reading};
    use crate::tests::scratch;

    #[test]
    fn remote_servers_need_an_encrypted_connection_unless_told_otherwise() {
        let root = scratch();
        std::fs::write(
            root.join(".env"),
            "BH_MY_FAR=mysql://me:p%40ss@db.example.com:3307/shop?charset=utf8\nBH_MY_NEAR=mariadb://root@127.0.0.1/shop\nBH_MY_OPEN=mysql://a@db.example.com/x?ssl-mode=DISABLED\nBH_MY_WRONG=postgres://x/y\n",
        )
        .unwrap();
        let read = |name: &str| options(&root, &json!({"connection":name}));
        let far = read("BH_MY_FAR").unwrap();
        assert_eq!(
            (far.tcp_port(), far.pass(), far.db_name()),
            (3307, Some("p@ss"), Some("shop"))
        );
        assert!(far.ssl_opts().is_some());
        assert!(read("BH_MY_NEAR").unwrap().ssl_opts().is_none());
        assert!(read("BH_MY_OPEN").unwrap().ssl_opts().is_none());
        assert!(read("BH_MY_WRONG").is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn statements_that_change_something_are_refused() {
        for good in [
            "select 1",
            "SHOW TABLES",
            "/* x */ with a as (select 1) select * from a",
        ] {
            assert!(reading(&json!({"sql":good})).is_ok(), "{good}");
        }
        for bad in [
            "delete from a",
            "set autocommit=1",
            "select 1 into outfile '/tmp/x'",
            "select 1 INTO @a",
            "",
        ] {
            assert!(reading(&json!({"sql":bad})).is_err(), "{bad}");
        }
    }
}
