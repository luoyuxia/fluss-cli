// SPDX-License-Identifier: Apache-2.0

use clap::{Args, Parser, Subcommand, ValueEnum};

#[derive(Parser)]
#[command(
    name = "fluss-cli",
    version,
    about,
    after_help = "With no command, enter the interactive shell or read statements from stdin.\nExample: fluss-cli -b localhost:9123 databases"
)]
pub struct Cli {
    /// Comma-separated addresses [env: FLUSS_BOOTSTRAP_SERVERS] [default: 127.0.0.1:9123]
    #[arg(
        short = 'b',
        long = "bootstrap-server",
        alias = "bootstrap-servers",
        global = true
    )]
    pub server: Option<String>,

    /// Named connection from FLUSS_<PROFILE>_BOOTSTRAP_SERVERS
    #[arg(long, global = true, env = "FLUSS_PROFILE")]
    pub profile: Option<String>,

    /// Initial Fluss database [default: fluss]
    #[arg(short, long, global = true, env = "FLUSS_DATABASE")]
    pub database: Option<String>,

    /// Let the interactive header scroll with results
    #[arg(long)]
    pub no_pin: bool,

    /// Output format
    #[arg(short, long, global = true, value_enum, default_value = "table")]
    pub output: Format,

    /// Deadline in seconds for each command
    #[arg(long, global = true, default_value = "30", value_parser=clap::value_parser!(u64).range(1..=86400))]
    pub timeout: u64,

    /// Execute one SQL statement
    #[arg(short, long)]
    pub execute: Option<String>,

    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Format {
    Table,
    Json,
    Jsonl,
}

#[derive(Subcommand)]
pub enum Command {
    /// List Fluss databases
    Databases,
    /// List tables in the current database
    Tables,
    /// Inspect cluster nodes and replica health
    #[command(subcommand)]
    Cluster(Cluster),
    /// List leaders and visible offsets for a table
    Buckets {
        #[command(flatten)]
        target: Target,
        /// Resolve offsets for an RFC 3339 timestamp
        #[arg(long)]
        at: Option<jiff::Timestamp>,
    },
    /// Inspect consumer groups without committing offsets
    #[command(subcommand)]
    Group(Group),
}

#[derive(Args)]
pub struct Target {
    /// Table name, optionally qualified with the database
    pub table: String,
    /// Required for partitioned tables
    #[arg(long)]
    pub partition: Option<String>,
}

#[derive(Subcommand)]
pub enum Cluster {
    /// List coordinator and tablet servers
    Nodes,
    /// Show replica and leader availability
    Health,
}

#[derive(Subcommand)]
pub enum Group {
    /// List groups with committed offsets
    List,
    /// Compare committed offsets with the end of each bucket
    Describe {
        group: String,
        #[arg(long)]
        table: String,
        #[arg(long)]
        partition: Option<String>,
    },
}

#[derive(Parser)]
#[command(name = "", no_binary_name = true, disable_help_subcommand = true)]
pub enum Request {
    // SQL is passed through verbatim, only backslash commands use clap.
    #[command(skip)]
    Sql(String),
    /// Switch the current database
    Use { database: String },
    #[command(flatten)]
    Admin(Command),
}
