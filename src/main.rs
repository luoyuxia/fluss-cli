// SPDX-License-Identifier: Apache-2.0

mod admin;
mod cli;
mod error;
mod output;
mod shell;
mod sql;

use std::env;
use std::io::{self, IsTerminal, Write};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use clap::Parser;
use datafusion::prelude::SessionContext;
use fluss::{client::FlussConnection, config::Config, metadata::TablePath};
use tokio::sync::OnceCell;

use crate::cli::{Cli, Format, Request};
use crate::error::{Error, Result};
use crate::output::Output;

const DEFAULT_SERVER: &str = "127.0.0.1:9123";
const DEFAULT_DATABASE: &str = "fluss";

struct Session {
    server: String,
    profile: String,
    initial_database: Option<String>,
    timeout: Duration,
    connection: OnceCell<Arc<FlussConnection>>,
    context: OnceCell<SessionContext>,
    format: Format,
    interactive: bool,
}

enum Mode {
    Once(Request),
    Script,
    Interactive,
}

impl Session {
    async fn connection(&self) -> Result<&Arc<FlussConnection>> {
        Ok(self
            .connection
            .get_or_try_init(|| async {
                let config = Config {
                    bootstrap_servers: self.server.clone(),
                    connect_timeout_ms: self.timeout.as_millis() as u64,
                    ..Config::default()
                };
                FlussConnection::new(config).await.map(Arc::new)
            })
            .await?)
    }

    fn table_path(&self, name: &str) -> Result<TablePath> {
        let database = self.current_database();
        let (db, table) = name.split_once('.').unwrap_or((&database, name));
        if db.is_empty() || table.is_empty() || table.contains('.') {
            return Err(Error::Usage("Expected TABLE or DATABASE.TABLE".into()));
        }
        Ok(TablePath::new(db, table))
    }

    async fn execute(&self, request: Request) -> Result<()> {
        let mut output = Output::new(self.format, self.interactive);
        let command = async {
            match request {
                Request::Sql(sql) => self.sql(&sql, &mut output).await,
                Request::Use { database } => self.use_database(database).await,
                Request::Admin(cmd) => self.admin(cmd, &mut output).await,
            }
        };
        tokio::select! {
            result = command => result,
            _ = tokio::time::sleep(self.timeout) => Err(Error::Timeout(self.timeout.as_secs())),
            signal = tokio::signal::ctrl_c() => {
                signal?;
                Err(Error::Interrupted)
            }
        }?;
        output.finish()
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            let _ = writeln!(io::stderr().lock(), "{e}");
            ExitCode::from(e.exit_code())
        }
    }
}

fn run() -> Result<()> {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(err) if !err.use_stderr() => {
            write!(io::stdout().lock(), "{err}")?;
            return Ok(());
        }
        Err(err) => return Err(Error::Usage(err.to_string().trim_end().into())),
    };
    let mode = match (cli.execute, cli.command) {
        (Some(_), Some(_)) => return Err(Error::Usage("Choose either -e or a subcommand".into())),
        (Some(sql), None) => Mode::Once(Request::Sql(sql)),
        (None, Some(cmd)) => Mode::Once(Request::Admin(cmd)),
        // Only stdin selects the input mode. Redirecting results (> out.json) keeps
        // the prompt on stderr, while a pipe or input file (< query.sql) runs a script.
        (None, None) if io::stdin().is_terminal() => Mode::Interactive,
        (None, None) => Mode::Script,
    };
    let server = if let Some(address) = cli.server {
        address
    } else if let Some(profile) = &cli.profile {
        let key = format!(
            "FLUSS_{}_BOOTSTRAP_SERVERS",
            profile.to_ascii_uppercase().replace('-', "_")
        );
        env::var(&key).map_err(|_| {
            Error::Usage(format!(
                "Set {key} or pass --bootstrap-server for profile {profile}"
            ))
        })?
    } else {
        env::var("FLUSS_BOOTSTRAP_SERVERS").unwrap_or_else(|_| DEFAULT_SERVER.into())
    };
    let profile = cli.profile.unwrap_or_else(|| match server.as_str() {
        DEFAULT_SERVER | "localhost:9123" => "dev".into(),
        _ => "direct".into(),
    });
    let session = Session {
        server,
        profile,
        initial_database: cli.database,
        connection: OnceCell::new(),
        timeout: Duration::from_secs(cli.timeout),
        context: OnceCell::new(),
        format: cli.output,
        interactive: matches!(mode, Mode::Interactive),
    };
    let runtime = tokio::runtime::Runtime::new()?;
    let result = runtime.block_on(async {
        let result = match mode {
            Mode::Once(req) => session.execute(req).await,
            Mode::Script => shell::script(&session).await,
            Mode::Interactive => shell::interactive(&session, !cli.no_pin).await,
        };
        if let Some(conn) = session.connection.get() {
            let close = conn.close(Duration::from_secs(2)).await;
            if result.is_ok() {
                close?;
            }
        }
        result
    });
    runtime.shutdown_timeout(Duration::from_secs(2));
    result
}
