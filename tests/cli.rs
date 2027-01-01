// SPDX-License-Identifier: Apache-2.0

use std::io::Write;
use std::process::{Command, Stdio};

use serde_json::{Value, json};

#[test]
fn closed_stdout_reports_a_failure_without_panicking() {
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let output = Command::new(env!("CARGO_BIN_EXE_fluss-cli"))
        .arg("--version")
        .stdout(writer)
        .output()
        .expect("failed to run fluss-cli");

    assert_eq!(output.status.code(), Some(1));
    let message = String::from_utf8_lossy(&output.stderr);
    assert!(!message.is_empty());
    assert!(!message.contains("panicked"));
}

#[test]
#[ignore = "requires a Fluss cluster with the default fluss database and shop.orders"]
fn sql_and_shell_commands_share_the_current_database() {
    let mut cli = Command::new(env!("CARGO_BIN_EXE_fluss-cli"))
        .args(["-d", "fluss", "-o", "jsonl"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let script = r"SET datafusion.catalog.default_schema = 'shop';
\tables
\use fluss
SHOW datafusion.catalog.default_schema;
";
    cli.stdin
        .take()
        .unwrap()
        .write_all(script.as_bytes())
        .unwrap();
    let output = cli.wait_with_output().unwrap();
    assert!(output.status.success());

    let rows = serde_json::Deserializer::from_slice(&output.stdout)
        .into_iter::<Value>()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert!(rows.contains(&json!({"table": "orders"})));
    assert_eq!(rows.last().unwrap()["value"], "fluss");
}
